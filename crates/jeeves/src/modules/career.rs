//! Mutually exclusive career modules. No gameplay data is stored here.
use super::*;

pub(super) static GATE: Mutex<()> = Mutex::new(());
const CONFIG_PREFIX: &str = "career.active.";
const MEMBERS: &[&str] = &["fishing", "exposure"];

pub(super) fn is_career(module: &str) -> bool {
    MEMBERS.contains(&module)
}

fn current(db: &DbHandle, server: &str) -> Result<String> {
    let selected = db
        .config_get_blocking(&format!("{CONFIG_PREFIX}{server}"))?
        .unwrap_or_else(|| "fishing".into());
    anyhow::ensure!(
        MEMBERS.contains(&selected.as_str()),
        "invalid persisted career selection; explicitly select fishing or exposure to recover"
    );
    Ok(selected)
}

pub(super) fn allowed(db: &DbHandle, module: &str, server: &str) -> bool {
    !is_career(module) || current(db, server).is_ok_and(|selected| selected == module)
}

pub(super) fn gameplay_enabled(
    base: &ModuleBase,
    module: &str,
    server: &str,
    channel: Option<&str>,
) -> bool {
    allowed(&base.db, module, server)
        && (!is_career(module)
            || base
                .settings
                .lock()
                .unwrap()
                .effective(module, "enabled", Some(server), channel)
                .is_none_or(|v| v == "true"))
}

pub(super) fn select(
    base: &ModuleBase,
    workers: &[Worker],
    server: &str,
    selected: Option<&str>,
) -> Result<String> {
    let _guard = GATE.lock().unwrap();
    let previous = current(&base.db, server).unwrap_or_else(|_| "invalid".into());
    if let Some(selected) = selected {
        anyhow::ensure!(MEMBERS.contains(&selected), "unknown career");
        anyhow::ensure!(
            workers.iter().any(|worker| worker.name == selected),
            "{selected} is not loaded; selection unchanged"
        );
        base.db
            .config_set_blocking(&format!("{CONFIG_PREFIX}{server}"), Some(selected))?;
        base.log
            .info("career", format!("{server}: {previous} -> {selected}"));
    }
    let active = current(&base.db, server)?;
    let loaded = workers.iter().any(|worker| worker.name == active);
    let operator_enabled = operator_control::enabled(&base.db, &active);
    let enabled = base
        .settings
        .lock()
        .unwrap()
        .effective(&active, "enabled", Some(server), None)
        .is_none_or(|value| value == "true");
    Ok(format!("{server}: active career {active} (previous {previous}; loaded: {loaded}; operator enabled: {operator_enabled}; network enabled: {enabled}; channel overrides still apply). Other career gameplay is blocked. Fishing timestamps are unchanged. If missing, load the selected module or explicitly select the other career."))
}

pub(super) fn inactive_response(base: &ModuleBase, module: &str, env: &EventEnvelope) {
    if current(&base.db, &env.server).is_err() {
        return;
    }
    let Event::Message(msg) = &env.event else {
        return;
    };
    if msg.is_action {
        return;
    }
    let target = msg
        .text
        .split_whitespace()
        .next()
        .and_then(|token| base.commands.lock().unwrap().resolve(token));
    if !target.is_some_and(|target| target.module == module) {
        return;
    }
    // Canonical and operator-owned aliases resolve through the original registry.
    let (key, default) = if module == "fishing" {
        ("fishing_retired", "The fishing industry has collapsed. Jeeves Media Group has acquired all outstanding fishing assets. Please use !hide to begin your new career.")
    } else {
        ("exposure_retired", "Jeeves Media Group has suspended field operations. Please use !cast to return to fishing.")
    };
    let text = base
        .theme
        .lock()
        .unwrap()
        .resolve("career", key, &[default.into()], &[]);
    let recipient = if msg.is_private {
        &msg.nick
    } else {
        &msg.target
    };
    if capture(&text) {
        return;
    }
    send_pm(base, &env.server, recipient, text);
}
