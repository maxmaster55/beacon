//! The draft, what is applied, and the minute in between.
//!
//! A change first lands in the draft. Applying puts it on the system and
//! starts a countdown; unless someone presses Keep, the earlier settings
//! come back. A change that cuts the person off from the router therefore
//! undoes itself.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use beacon_proto::net::{Config, ServerMsg, Staged, KEY_KEPT};

use crate::db::Store;
use crate::{blocklist, demo, keys, validate, Shared};

const APPLIED_KEY: &str = "applied";
const DRAFT_KEY: &str = "draft";

struct Pending {
    previous: Config,
    deadline: Instant,
    /// What changed, for the record once it is kept.
    note: String,
    generation: u64,
}

pub struct Stage {
    /// What the system is running now.
    pub applied: Config,
    pub draft: Config,
    pending: Option<Pending>,
    generation: u64,
    /// Why what is applied is not on the system, when it could not be put
    /// there.
    pub trouble: Option<String>,
    /// Whether further tries at putting it there are under way.
    retrying: bool,
}

/// How long an applied change waits to be kept.
fn confirm_time() -> Duration {
    // Tests shorten it.
    let seconds = std::env::var("BEACON_CONFIRM_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60);
    Duration::from_secs(seconds)
}

impl Stage {
    pub fn load(db: &crate::db::Db, demo: bool) -> Stage {
        let read = |key: &str| {
            let json = db.get(key)?;
            serde_json::from_str::<Config>(&json)
                .map_err(|e| e.to_string())
                .and_then(validate::check)
                .map_err(|e| beacon_kit::log!("the saved settings ({key}) cannot be used: {e}"))
                .ok()
        };
        let applied = read(APPLIED_KEY).unwrap_or_else(|| {
            if demo {
                // Stored at once: its keys are made up on the spot, and must
                // be the same ones after a restart.
                let sample = demo::sample_config();
                db.set(
                    APPLIED_KEY,
                    &serde_json::to_string(&sample).expect("configurations serialise"),
                );
                sample
            } else {
                Config::default()
            }
        });
        let draft = read(DRAFT_KEY).unwrap_or_else(|| applied.clone());
        Stage {
            applied,
            draft,
            pending: None,
            generation: 0,
            trouble: None,
            retrying: false,
        }
    }

    /// The configuration that is known to be good: what was last kept.
    pub fn kept(&self) -> &Config {
        self.pending.as_ref().map_or(&self.applied, |p| &p.previous)
    }

    /// Whether something was applied that nobody has kept yet.
    pub fn waits_for_keep(&self) -> bool {
        self.pending.is_some()
    }
}

/// The WireGuard key and the SSH key stay on the server.
fn redact(mut config: Config) -> Config {
    config.vpn.private_key.clear();
    if !config.tunnel.private_key.is_empty() {
        config.tunnel.private_key = KEY_KEPT.into();
    }
    config
}

/// Where things stand, for the page.
pub fn message(shared: &Shared) -> ServerMsg {
    let stage = shared.stage.lock().unwrap();
    let registry = shared.registry.lock().unwrap();
    ServerMsg::Staged(Staged {
        changes: validate::changes(&stage.applied, &stage.draft, &|mac| registry.name_of(mac)),
        applied: redact(stage.applied.clone()),
        draft: redact(stage.draft.clone()),
        confirm: stage.pending.as_ref().map(|pending| {
            pending
                .deadline
                .saturating_duration_since(Instant::now())
                .as_secs() as u32
        }),
    })
}

fn broadcast(shared: &Shared) {
    // No receivers just means no browser is open.
    let _ = shared.wire.send(message(shared));
}

/// Replaces the draft, after checking it.
pub fn set_draft(shared: &Shared, mut config: Config) -> Result<(), String> {
    {
        let mut stage = shared.stage.lock().unwrap();
        // The page never has the key; an empty one means "the one you hold".
        if keys::public_of(&config.vpn.private_key).is_none() {
            config.vpn.private_key = stage.draft.vpn.private_key.clone();
        }
        if keys::public_of(&config.vpn.private_key).is_none() {
            // Whatever was stored is not a key: start without one.
            config.vpn.private_key.clear();
        }
        if config.vpn.enabled && config.vpn.private_key.is_empty() {
            config.vpn.private_key = keys::pair().0;
        }
        config.vpn.public_key = keys::public_of(&config.vpn.private_key).unwrap_or_default();
        if config.tunnel.private_key == KEY_KEPT {
            config.tunnel.private_key = stage.draft.tunnel.private_key.clone();
        }
        let config = validate::check(config)?;
        validate::conflicts(&config)?;
        let json = serde_json::to_string(&config).expect("configurations serialise");
        if !shared.db.set(DRAFT_KEY, &json) {
            return Err("The change was not saved: the database could not be written.".into());
        }
        stage.draft = config;
    }
    broadcast(shared);
    Ok(())
}

pub fn discard(shared: &Shared) {
    {
        let mut stage = shared.stage.lock().unwrap();
        stage.draft = stage.applied.clone();
        let json = serde_json::to_string(&stage.draft).expect("configurations serialise");
        shared.db.set(DRAFT_KEY, &json);
    }
    broadcast(shared);
}

/// Makes the system match `config`. Whatever happened, the rules may have
/// been reloaded, which empties the sets of devices held back, so they are
/// sent again on the next observation.
async fn apply_system(shared: &Shared, config: &Config) -> Result<Vec<String>, String> {
    // Rules name a device by its first address; the system needs every
    // address it has used, or a phone that made a new one escapes them.
    let expanded: Config = shared.registry.lock().unwrap().expand(config);
    let result = shared.system.apply(&expanded).await;
    *shared.enforced_sent.lock().unwrap() = None;
    result
}

/// Puts what is applied on the system again: when the server starts, so
/// the router routes after a reboot without anyone opening the page, and
/// when a device with rules turns up with a new address.
pub async fn reapply(shared: &Arc<Shared>) {
    let _guard = shared.applying.lock().await;
    // Read under the lock, so a change applied meanwhile is not undone.
    let config = shared.stage.lock().unwrap().applied.clone();
    let result = apply_system(shared, &config).await.map(drop);
    if let Err(message) = &result {
        beacon_kit::log!("the applied settings were not put on the system: {message}");
    }
    settle(shared, result);
}

/// Seconds between further tries at putting on what should be on already. A
/// try makes the ports take up their settings again, so there is no end to
/// how much good it does, but one to how often.
const TRIES: [u64; 4] = [5, 15, 60, 300];

/// Records whether what is applied is on the system. If it is not, that is
/// an alert, and it is tried a few more times: at boot, a network card or
/// systemd-networkd can come up after Beacon.
fn settle(shared: &Arc<Shared>, result: Result<(), String>) {
    let failed = result.is_err();
    {
        let mut stage = shared.stage.lock().unwrap();
        stage.trouble = result.err();
        if !failed || stage.retrying || !shared.system.can_apply() {
            return;
        }
        stage.retrying = true;
    }
    let shared = shared.clone();
    tokio::spawn(async move {
        for wait in TRIES {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            let _guard = shared.applying.lock().await;
            let config = {
                let stage = shared.stage.lock().unwrap();
                if stage.trouble.is_none() {
                    break;
                }
                stage.applied.clone()
            };
            let result = apply_system(&shared, &config).await.map(drop);
            let done = result.is_ok();
            shared.stage.lock().unwrap().trouble = result.err();
            if done {
                shared.emit("The settings are on the router now.");
                broadcast(&shared);
                break;
            }
        }
        shared.stage.lock().unwrap().retrying = false;
    });
}

/// The devices any settings name: applied, waiting to be kept, or in the
/// draft. A tidy never forgets those or folds two of them together.
pub fn ruled(shared: &Shared) -> BTreeSet<String> {
    let stage = shared.stage.lock().unwrap();
    [&stage.applied, &stage.draft, stage.kept()]
        .iter()
        .flat_map(|config| config.devices.iter().map(|rule| rule.mac.clone()))
        .collect()
}

/// Puts the draft on the system and starts the countdown.
pub async fn apply(shared: &Arc<Shared>) -> Result<(), String> {
    let _guard = shared.applying.lock().await;
    let (draft, previous, note) = {
        let stage = shared.stage.lock().unwrap();
        if stage.pending.is_some() {
            return Err("Press Keep or go back first: the last change is still waiting.".into());
        }
        if stage.draft == stage.applied {
            return Err("There is nothing to apply.".into());
        }
        let registry = shared.registry.lock().unwrap();
        let changes = validate::changes(&stage.applied, &stage.draft, &|mac| registry.name_of(mac));
        (
            stage.draft.clone(),
            stage.applied.clone(),
            changes.join("; "),
        )
    };
    if let Err(message) = apply_system(shared, &draft).await {
        // Whatever half-happened, put the earlier settings back.
        let restored = apply_system(shared, &previous).await.map(drop);
        let but = match &restored {
            Ok(()) => "That could not be applied, so the earlier settings are still in place.",
            Err(_) => "That could not be applied, and neither could the earlier settings. Beacon tries those again.",
        };
        settle(shared, restored);
        return Err(format!("{but} {message}"));
    }
    settle(shared, Ok(()));
    let wait = confirm_time();
    let generation = {
        let mut stage = shared.stage.lock().unwrap();
        stage.generation += 1;
        stage.applied = draft;
        stage.pending = Some(Pending {
            previous,
            deadline: Instant::now() + wait,
            note,
            generation: stage.generation,
        });
        stage.generation
    };
    broadcast(shared);
    let shared = shared.clone();
    tokio::spawn(async move {
        tokio::time::sleep(wait).await;
        let why = "Nobody pressed Keep in time, so the earlier settings are back.";
        // Only this change: one kept, and another applied while the timer
        // woke up, stays.
        let _ = go_back(&shared, why, Some(generation)).await;
    });
    Ok(())
}

/// Makes what was just applied permanent.
pub async fn keep(shared: &Arc<Shared>) -> Result<(), String> {
    let _guard = shared.applying.lock().await;
    let lists_changed = {
        let mut stage = shared.stage.lock().unwrap();
        if stage.pending.is_none() {
            return Err("There is nothing waiting to be kept.".into());
        }
        if let Some(path) = &shared.config_file {
            crate::config_file::write(path, &stage.applied)?;
        }
        let json = serde_json::to_string(&stage.applied).expect("configurations serialise");
        if !shared.db.set(APPLIED_KEY, &json) {
            return Err("The settings were not kept: the database could not be written. Check that the disk is not full.".into());
        }
        let pending = stage
            .pending
            .take()
            .ok_or("There is nothing waiting to be kept.")?;
        shared
            .db
            .add_revision(beacon_kit::now(), &pending.note, &json);
        blocklist::sources(&stage.applied) != blocklist::sources(&pending.previous)
            || stage.applied.dns.allow != pending.previous.dns.allow
    };
    shared.emit("New settings were applied and kept.");
    if lists_changed {
        shared.lists_changed.notify_one();
    }
    broadcast(shared);
    Ok(())
}

/// Goes back to the settings from before the last apply. The draft stays,
/// so the change can be corrected and tried again.
pub async fn revert(shared: &Arc<Shared>, why: &str) -> Result<(), String> {
    go_back(shared, why, None).await
}

/// Goes back from the waiting change, or, given a generation, only when
/// that is the change still waiting. The check is made under the apply
/// lock, so nothing can keep or apply between it and going back.
async fn go_back(shared: &Arc<Shared>, why: &str, only: Option<u64>) -> Result<(), String> {
    let _guard = shared.applying.lock().await;
    let previous = {
        let mut stage = shared.stage.lock().unwrap();
        let waiting = stage.pending.as_ref().map(|pending| pending.generation);
        if only.is_some_and(|generation| waiting != Some(generation)) {
            return Err("That change is no longer the one waiting.".into());
        }
        let pending = stage
            .pending
            .take()
            .ok_or("There is nothing to go back from.")?;
        stage.applied = pending.previous.clone();
        pending.previous
    };
    let result = apply_system(shared, &previous).await.map(drop);
    settle(shared, result.clone());
    if let Some(path) = &shared.config_file {
        crate::config_file::write(path, &previous)?;
    }
    shared.emit(why);
    broadcast(shared);
    result
        .map_err(|message| format!("Going back failed: {message}"))
}
