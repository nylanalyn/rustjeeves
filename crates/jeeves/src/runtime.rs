//! Runtime supervisors for the two modes. Wires together the DB, log bus, IRC actors (one per
//! network), module host, and (in interactive mode) the TUI.

use crate::action::{AppRequest, Control, TransportAction};
use crate::adminapi::{self, AdminState, EventLog};
use crate::backup::BackupHandle;
use crate::config::{ConnectionKind, ServerConfig};
use crate::db::DbHandle;
use crate::fluxer;
use crate::irc;
use crate::log_bus::LogBus;
use crate::modules::{self, ModuleControl, ModuleHost, ModulePaths, ServerRegistry};
use crate::perms;
use crate::publicweb::{self, PublicWebState};
use crate::theme::ThemeStore;
use crate::tui;
use anyhow::Result;
use jeeves_abi::{Category, EventEnvelope, Level};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Spawn the connection actor for `cfg` (IRC or Fluxer, per `cfg.kind`), returning its task
/// handle and an action sender.
fn spawn_connection(
    cfg: ServerConfig,
    log: LogBus,
    events: mpsc::Sender<EventEnvelope>,
    casemappings: crate::casemapping::CaseMappingRegistry,
) -> (JoinHandle<()>, mpsc::Sender<TransportAction>) {
    let (action_tx, action_rx) = mpsc::channel(64);
    let label = cfg.label.clone();
    let kind = cfg.kind;
    let handle = tokio::spawn(async move {
        let mut action_rx = action_rx;
        let mut delay = Duration::from_secs(1);
        // Consecutive short-lived connection failures. Fluxer gives up after a few (a bad token
        // or a blocked IP would otherwise retry forever); IRC keeps retrying as before.
        let mut failures = 0u32;
        loop {
            let started = std::time::Instant::now();
            let category = kind.as_str();
            let result = match kind {
                ConnectionKind::Irc => irc::run(
                    cfg.clone(),
                    log.clone(),
                    &mut action_rx,
                    events.clone(),
                    casemappings.clone(),
                )
                .await
                .map(|exit| match exit {
                    irc::RunExit::StopRequested => TransportExit::StopRequested,
                    irc::RunExit::Disconnected => TransportExit::Disconnected,
                }),
                ConnectionKind::Fluxer => {
                    fluxer::run(cfg.clone(), log.clone(), &mut action_rx, events.clone())
                        .await
                        .map(|exit| match exit {
                            fluxer::RunExit::StopRequested => TransportExit::StopRequested,
                            fluxer::RunExit::Disconnected => TransportExit::Disconnected,
                        })
                }
            };
            match result {
                Ok(TransportExit::StopRequested) => break,
                Ok(TransportExit::Disconnected) => {}
                Err(e) => log.error(category, format!("[{label}] connection ended: {e}")),
            }
            crate::members::forget_network(&label);
            let _ = events
                .send(EventEnvelope {
                    server: label.clone(),
                    event: jeeves_abi::Event::Disconnected,
                })
                .await;
            if started.elapsed() >= Duration::from_secs(60) {
                delay = Duration::from_secs(1);
                failures = 0;
            } else if kind == ConnectionKind::Fluxer {
                failures += 1;
                if failures >= 3 {
                    // ERROR level so the admin bridge (/v1/events) surfaces it to the operator.
                    log.error(
                        category,
                        format!(
                            "[{label}] giving up after {failures} failed fluxer connection attempts — check the bot token, gateway URL, and that the bot is in the guild"
                        ),
                    );
                    break;
                }
            }
            log.info(
                kind.as_str(),
                format!("[{label}] reconnecting in {}s", delay.as_secs()),
            );
            let deadline = tokio::time::Instant::now() + delay;
            loop {
                tokio::select! {
                    _ = tokio::time::sleep_until(deadline) => break,
                    action = action_rx.recv() => match action {
                        Some(TransportAction::Quit(_)) | None => return,
                        Some(action) => log.debug(
                            kind.as_str(),
                            format!("[{label}] dropped action while disconnected: {action:?}"),
                        ),
                    },
                }
            }
            delay = (delay * 2).min(Duration::from_secs(60));
        }
    });
    (handle, action_tx)
}

/// Unified exit type so the reconnect loop can treat both transports identically.
enum TransportExit {
    Disconnected,
    StopRequested,
}

/// Subscribe to the log bus and persist every event to the DB.
fn spawn_db_sink(log: &LogBus, db: DbHandle) {
    let mut rx = log.subscribe();
    tokio::spawn(async move {
        while let Ok(ev) = rx.recv().await {
            let _ = db.append_log(ev).await;
        }
    });
}

/// Shared wiring used by both modes.
struct Core {
    db: DbHandle,
    log: LogBus,
    modhost: ModuleHost,
    control_rx: mpsc::Receiver<Control>,
    control_tx: mpsc::Sender<Control>,
    registry: ServerRegistry,
    connected_networks: Arc<Mutex<HashSet<String>>>,
    /// Inlet for IRC events: the permission resolver, which enriches messages with the sender's
    /// role and forwards to the module host.
    events_in: mpsc::Sender<EventEnvelope>,
    handles: HashMap<String, JoinHandle<()>>,
    backups: BackupHandle,
}

#[derive(Clone, Copy)]
pub struct RuntimePaths<'a> {
    pub modules: &'a str,
    pub theme: &'a str,
    pub capabilities: &'a str,
    pub exports: &'a str,
    pub local_rules: Option<&'a str>,
}

impl Core {
    fn new(db: DbHandle, log: LogBus, paths: RuntimePaths<'_>) -> Self {
        spawn_db_sink(&log, db.clone());
        let backups = BackupHandle::spawn(db.clone(), log.clone());
        let registry: ServerRegistry = Arc::new(Mutex::new(HashMap::new()));
        let connected_networks = Arc::new(Mutex::new(HashSet::new()));
        let (control_tx, control_rx) = mpsc::channel::<Control>(32);
        let theme = ThemeStore::open(paths.theme);
        let modhost = modules::spawn(
            ModulePaths {
                modules_dir: paths.modules.into(),
                capabilities_path: paths.capabilities.into(),
                export_dir: paths.exports.into(),
                local_rules_path: paths.local_rules.map(std::path::PathBuf::from),
            },
            registry.clone(),
            control_tx.clone(),
            db.clone(),
            log.clone(),
            theme,
        );
        let events_in = perms::spawn(
            db.clone(),
            log.clone(),
            modhost.events.clone(),
            connected_networks.clone(),
        );
        Core {
            db,
            log,
            modhost,
            control_rx,
            control_tx,
            registry,
            connected_networks,
            events_in,
            handles: HashMap::new(),
            backups,
        }
    }

    /// Start the Discord/admin HTTP API if a token was configured. Surfaces ERROR + COMMAND log
    /// events to the API's `/v1/events` buffer.
    fn start_admin(&self, admin: Option<(String, String)>) {
        let Some((bind, token)) = admin else {
            return;
        };
        let events = Arc::new(Mutex::new(EventLog::default()));
        {
            let events = events.clone();
            let mut rx = self.log.subscribe();
            tokio::spawn(async move {
                while let Ok(ev) = rx.recv().await {
                    if matches!(ev.level, Level::Error) || matches!(ev.category, Category::Command)
                    {
                        events
                            .lock()
                            .unwrap()
                            .push(format!("[{}] {}", ev.source, ev.message));
                    }
                }
            });
        }
        let state = AdminState {
            db: self.db.clone(),
            registry: self.registry.clone(),
            connected_networks: self.connected_networks.clone(),
            control: self.control_tx.clone(),
            modules: self.modhost.names.clone(),
            module_admin: Some(self.modhost.module_admin.clone()),
            events,
        };
        adminapi::serve(bind, token, state, self.log.clone());
    }

    fn start_public_web(&self, bind: Option<String>) {
        let Some(bind) = bind else { return };
        publicweb::serve(
            bind,
            PublicWebState {
                db: self.db.clone(),
                achievements: self.modhost.achievements.clone(),
                settings: self.modhost.settings.clone(),
            },
            self.log.clone(),
        );
    }

    /// (Re)connect every enabled server profile. Rebuilds the action registry so module sends
    /// reach the live actors.
    async fn connect_all(&mut self) {
        let servers = match self.db.load_servers().await {
            Ok(s) => s,
            Err(e) => {
                self.log.error("main", format!("config load failed: {e}"));
                return;
            }
        };
        let enabled: Vec<ServerConfig> = servers
            .into_iter()
            .filter(|s| s.enabled && s.ready_to_connect())
            .collect();
        if enabled.is_empty() {
            self.log.info(
                "main",
                "no enabled servers configured — add one in Settings",
            );
            return;
        }
        for cfg in enabled {
            let label = cfg.label.clone();
            // Surface weak admin identities at every connect, so headless operators see them too.
            let db = self.db.clone();
            let server_id = cfg.id;
            if let Ok(Ok(admins)) =
                tokio::task::spawn_blocking(move || db.load_admins_blocking(server_id)).await
            {
                for admin in admins {
                    if let Some(warning) = admin.identity_warning() {
                        self.log.error(
                            "perms",
                            format!("[{label}] admin '{}': {warning}", admin.nick),
                        );
                    }
                }
            }
            let (handle, action_tx) = spawn_connection(
                cfg,
                self.log.clone(),
                self.events_in.clone(),
                self.db.casemappings(),
            );
            self.registry
                .lock()
                .unwrap()
                .insert(label.clone(), action_tx);
            self.handles.insert(label, handle);
        }
    }

    async fn reconnect_all(&mut self) {
        self.quit_all().await;
        self.connect_all().await;
    }

    /// Gracefully stop all IRC actors: send QUIT to each, then wait for the connection to close
    /// (flushing the QUIT), aborting any that linger past a short grace period.
    async fn quit_all(&mut self) {
        let message = shutdown_quit_message();
        {
            let reg = self.registry.lock().unwrap();
            for tx in reg.values() {
                let _ = tx.try_send(TransportAction::Quit(Some(message.into())));
            }
        } // drop the std Mutex guard before awaiting

        for (label, mut handle) in self.handles.drain() {
            if tokio::time::timeout(Duration::from_millis(2000), &mut handle)
                .await
                .is_err()
            {
                self.log
                    .debug("main", format!("[{label}] did not QUIT in time; aborting"));
                handle.abort();
            }
        }
        self.registry.lock().unwrap().clear();
        self.connected_networks.lock().unwrap().clear();
    }
}

fn shutdown_quit_message() -> &'static str {
    const MESSAGES: &[&str] = &[
        "Jeeves is polishing the silver; service will resume shortly.",
        "Jeeves withdraws to attend to the household accounts.",
        "Jeeves has been summoned below stairs.",
        "Jeeves is seeing to a small matter of service.",
    ];
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as usize)
        .unwrap_or(0);
    MESSAGES[seconds % MESSAGES.len()]
}

#[cfg(unix)]
async fn terminate_signal() {
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(mut signal) => {
            let _ = signal.recv().await;
        }
        Err(_) => std::future::pending::<()>().await,
    }
}

#[cfg(not(unix))]
async fn terminate_signal() {
    std::future::pending::<()>().await
}

/// Headless: connect and run, logging to stdout and the DB until ctrl-c, disconnect, or a module
/// requests shutdown.
pub async fn run_headless(
    db: DbHandle,
    log: LogBus,
    paths: RuntimePaths<'_>,
    admin: Option<(String, String)>,
    public_bind: Option<String>,
) -> Result<()> {
    // Stdout sink.
    {
        let mut rx = log.subscribe();
        tokio::spawn(async move {
            while let Ok(ev) = rx.recv().await {
                println!(
                    "[{}] {:<7} {:<8} {}: {}",
                    ev.ts,
                    level_str(ev.level),
                    cat_str(ev.category),
                    ev.source,
                    ev.message
                );
            }
        });
    }

    let mut core = Core::new(db, log.clone(), paths);
    core.start_admin(admin);
    core.start_public_web(public_bind);
    core.connect_all().await;

    loop {
        tokio::select! {
            ctl = core.control_rx.recv() => {
                match ctl {
                    Some(Control::Reload) => { let _ = core.modhost.control.send(ModuleControl::Reload).await; }
                    Some(Control::Refresh) => core.reconnect_all().await,
                    Some(Control::Shutdown) | None => {
                        log.info("main", "shutting down (module request)");
                        break;
                    }
                }
            }
            _ = tokio::signal::ctrl_c() => {
                log.info("main", "shutting down (ctrl-c)");
                break;
            }
            _ = terminate_signal() => {
                log.info("main", "shutting down (signal)");
                break;
            }
        }
    }
    core.quit_all().await;
    Ok(())
}

/// Interactive: launch the TUI and supervise the IRC connections + modules in the background.
pub async fn run_interactive(
    db: DbHandle,
    log: LogBus,
    paths: RuntimePaths<'_>,
    admin: Option<(String, String)>,
    public_bind: Option<String>,
    no_connect: bool,
) -> Result<()> {
    // Bridge log bus -> TUI (std channel the blocking TUI thread can drain).
    let (tui_log_tx, tui_log_rx) = std::sync::mpsc::channel();
    {
        let mut rx = log.subscribe();
        tokio::spawn(async move {
            while let Ok(ev) = rx.recv().await {
                if tui_log_tx.send(ev).is_err() {
                    break;
                }
            }
        });
    }

    let (app_tx, mut app_rx) = mpsc::channel::<AppRequest>(32);

    let mut core = Core::new(db.clone(), log.clone(), paths);
    core.start_public_web(public_bind);

    let tui_handle = {
        let app_tx = app_tx.clone();
        let db = db.clone();
        let log = log.clone();
        let commands = core.modhost.commands.clone();
        let settings = core.modhost.settings.clone();
        let scheduler = core.modhost.scheduler.clone();
        let backups = core.backups.clone();
        let profile_admin = core.modhost.profile_admin.clone();
        tokio::task::spawn_blocking(move || {
            tui::run(
                db,
                log,
                tui_log_rx,
                app_tx,
                tui::Services {
                    commands,
                    settings,
                    scheduler,
                    backups,
                    profile_admin,
                },
            )
        })
    };
    core.start_admin(admin);
    if !no_connect {
        core.connect_all().await;
    }

    loop {
        tokio::select! {
            req = app_rx.recv() => match req {
                Some(AppRequest::Reconnect) => core.reconnect_all().await,
                Some(AppRequest::Shutdown) | None => break,
            },
            ctl = core.control_rx.recv() => match ctl {
                Some(Control::Reload) => { let _ = core.modhost.control.send(ModuleControl::Reload).await; }
                Some(Control::Refresh) => core.reconnect_all().await,
                Some(Control::Shutdown) => break,
                None => {}
            },
            _ = tokio::signal::ctrl_c() => break,
            _ = terminate_signal() => break,
        }
    }

    core.quit_all().await;
    let _ = tui_handle.await;
    Ok(())
}

fn level_str(l: Level) -> &'static str {
    match l {
        Level::Error => "ERROR",
        Level::Info => "INFO",
        Level::Debug => "DEBUG",
    }
}

fn cat_str(c: Category) -> &'static str {
    match c {
        Category::Error => "ERROR",
        Category::Debug => "DEBUG",
        Category::Message => "MESSAGE",
        Category::Command => "COMMAND",
    }
}
