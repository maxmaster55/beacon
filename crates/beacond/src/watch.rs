//! The loops that keep Beacon's picture of the network current, and the
//! chores that run by the clock: bedtimes, blocklists, the dynamic name.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use beacon_proto::net::{
    BudgetAction, BudgetState, Config, FirewallStats, HistoryPoint, Internet, Link, PeerStatus,
    Role, Snapshot, Tool, Used, GUEST_BRIDGE, LAN_BRIDGE, VPN_IFACE,
};
use beacon_proto::{Alert, Level};
use chrono::{Datelike, Local, Timelike};

use crate::budget::{self, gb};
use crate::db::Store;
use crate::observe::Observed;
use crate::usage::Counter;
use crate::devices::Update;
use crate::{blocklist, render, stage, validate, Shared};

const OBSERVE_EVERY: Duration = Duration::from_secs(2);
/// A history point is stored every this many observations.
const SAMPLE_EVERY: u64 = 5;
/// What was used is written to the database every this many observations,
/// and when the day changes.
const FLUSH_EVERY: u64 = 15;
const PING_EVERY: Duration = Duration::from_secs(5);
/// Pings remembered for the loss figure: an hour's worth.
const PINGS_KEPT: usize = 720;
const LISTS_EVERY: Duration = Duration::from_secs(24 * 3600);
const DDNS_EVERY: Duration = Duration::from_secs(300);
/// Devices that turn up this soon after the very first start are not news.
const SETTLE_SECS: u64 = 120;
const BORN_KEY: &str = "born";
const LISTED_KEY: &str = "lists_names";
const LISTS_UPDATED_KEY: &str = "lists_updated";
const DDNS_KEY: &str = "ddns_address";

/// How the internet connection has been answering.
#[derive(Default)]
pub struct Line {
    pub latency_ms: Option<f32>,
    answered: VecDeque<bool>,
}

impl Line {
    fn note(&mut self, reply: Option<f32>) {
        self.latency_ms = reply;
        if self.answered.len() == PINGS_KEPT {
            self.answered.pop_front();
        }
        self.answered.push_back(reply.is_some());
    }

    /// Pings lost, 0 to 100.
    pub fn loss(&self) -> f32 {
        if self.answered.is_empty() {
            return 0.0;
        }
        let lost = self.answered.iter().filter(|ok| !**ok).count();
        lost as f32 * 100.0 / self.answered.len() as f32
    }
}

/// Counts since midnight from a counter that only grows, or restarts.
#[derive(Default)]
struct Daily {
    counter: Counter,
    today: u64,
}

impl Daily {
    fn add(&mut self, total: u64) {
        self.today += self.counter.take(total);
    }
}

/// Which part each interface plays, according to the settings.
pub fn roles(links: &mut [Link], config: &Config) {
    for link in links {
        link.role = if link.name == render::wan_dev(config) || link.name == config.wan.iface {
            Role::Internet
        } else if link.name == LAN_BRIDGE || config.lan.ifaces.contains(&link.name) {
            Role::Home
        } else if link.name == GUEST_BRIDGE || link.name == render::GUEST_AP {
            Role::Guest
        } else if link.name == VPN_IFACE {
            Role::Vpn
        } else if config.wifi.enabled && link.name == config.wifi.iface {
            Role::Wifi
        } else {
            Role::Other
        };
    }
}

/// The devices whose bedtime includes `minutes` after midnight.
pub fn asleep(config: &Config, minutes: u32) -> Vec<String> {
    config
        .devices
        .iter()
        .filter(|rule| rule.bedtime)
        .filter(|rule| {
            let (Some(from), Some(to)) = (
                validate::clock_minutes(&rule.bed_from),
                validate::clock_minutes(&rule.bed_to),
            ) else {
                return false;
            };
            if from <= to {
                (from..to).contains(&minutes)
            } else {
                // Over midnight.
                minutes >= from || minutes < to
            }
        })
        .map(|rule| rule.mac.clone())
        .collect()
}

/// The problems that are true now, worst first.
pub fn evaluate(
    snapshot: &Snapshot,
    config: &Config,
    tools: &[Tool],
    demo: bool,
    root: bool,
    metered: bool,
) -> Vec<Alert> {
    let mut found = Vec::new();
    let mut add = |key: String, level: Level, text: String| {
        found.push(Alert {
            key,
            level,
            text,
            since: 0,
        })
    };
    let active = render::active(config);
    if !active {
        add(
            "setup".into(),
            Level::Info,
            "Beacon is only watching. Choose the internet port and a home port in Settings to start routing.".into(),
        );
    } else if !snapshot.internet.up {
        add(
            "internet".into(),
            Level::Critical,
            "The internet connection is down.".into(),
        );
    } else if snapshot.internet.loss >= 20.0 {
        add(
            "loss".into(),
            Level::Warn,
            format!(
                "The internet connection is losing {:.0}% of what is sent.",
                snapshot.internet.loss
            ),
        );
    }
    if !demo && !root {
        add(
            "root".into(),
            Level::Warn,
            "beacond is not running as root: it can show the network but not change it.".into(),
        );
    }
    if active && root && !metered {
        // The meter also holds downloads to their limits; say what is lost.
        let limited = config.qos.default_limit_mbit > 0
            || (config.budget.enabled && config.budget.action == BudgetAction::Slow)
            || config.devices.iter().any(|rule| rule.own_limit().is_some());
        add(
            "meter".into(),
            Level::Warn,
            if limited {
                "Downloads are not being counted or limited per device: speed limits hold for uploads only."
            } else {
                "Downloads are not being counted per device."
            }
            .into(),
        );
    }
    if let Some(budget) = &snapshot.budget {
        let of = format!("{} of {}", gb(budget.used), gb(budget.allowance));
        match budget.state {
            BudgetState::Spent => add(
                "budget".into(),
                Level::Critical,
                format!("The data budget is used up: {of}."),
            ),
            BudgetState::Warn => add(
                "budget".into(),
                Level::Warn,
                format!(
                    "{}% of the data budget is used: {of}.",
                    u128::from(budget.used) * 100 / u128::from(budget.allowance)
                ),
            ),
            BudgetState::Pace | BudgetState::Fine => {}
        }
        // Today's share stays the same all day, so this comes at most once
        // a day and goes at midnight.
        if budget.heavy_day {
            add(
                "budget:pace".into(),
                Level::Warn,
                format!(
                    "Today has used {} of the data budget, more than its share of {}.",
                    gb(budget.today_used),
                    gb(budget.today_share)
                ),
            );
        }
    }
    let missing = |name: &str| tools.iter().any(|tool| tool.name == name && !tool.found);
    let wanted = [
        ("networkctl", active),
        ("nft", active),
        ("dnsmasq", active),
        ("hostapd", config.wifi.enabled),
        ("tc", config.qos.enabled),
    ];
    for (name, needed) in wanted {
        if needed && missing(name) {
            let what = tools
                .iter()
                .find(|tool| tool.name == name)
                .map_or("", |tool| &tool.needed_for);
            add(
                format!("tool:{name}"),
                Level::Critical,
                format!("{name} is not installed. It is needed for {what}."),
            );
        }
    }
    for device in snapshot.devices.iter().filter(|device| device.is_new) {
        add(
            format!("new:{}", device.mac),
            Level::Warn,
            format!("A new device joined: {}.", device.name),
        );
    }
    found.sort_by(|a, b| b.level.cmp(&a.level));
    found
}

fn megabits(bytes_per_second: f64) -> f32 {
    (bytes_per_second * 8.0 / 1_000_000.0) as f32
}

/// Watches the network: every two seconds, what is connected and how much
/// is flowing.
pub async fn observe_loop(shared: Arc<Shared>) {
    let born = match shared.db.get(BORN_KEY).and_then(|v| v.parse::<u64>().ok()) {
        Some(born) => born,
        None => {
            let now = beacon_kit::now();
            shared.db.set(BORN_KEY, &now.to_string());
            now
        }
    };
    let started = Instant::now();
    let tools = shared.system.tools();
    let (mut line_down, mut line_up) = (Counter::default(), Counter::default());
    // Where the line's totals last came from; a change of source is a new start.
    let mut line_counted = None;
    let mut dropped = Daily::default();
    let mut reading_file = budget::ReadingFile::default();
    let mut day = 0;
    let mut tick: u64 = 0;
    let mut last = Instant::now();
    let mut was_up: Option<bool> = None;
    let mut connected: Vec<u32> = Vec::new();
    loop {
        let config = shared.stage.lock().unwrap().applied.clone();
        // A role given to a device holds for every address it has used.
        let expanded: Config = shared.registry.lock().unwrap().expand(&config);
        let mut seen: Observed = shared.system.observe(&expanded).await;
        let metered = seen.metered;
        let dt = last.elapsed().as_secs_f64().max(0.001);
        last = Instant::now();
        let now = beacon_kit::now();
        let local = Local::now();
        let today = local.ordinal();
        if today != day {
            day = today;
            dropped.today = 0;
        }
        roles(&mut seen.links, &config);

        // The data budget's period, after any figure the provider left.
        reading_file.poll(&shared);
        let date = local.date_naive();
        let (period, figure) = budget::current(&shared, &config.budget, date);
        if line_counted != Some(seen.line_counted) {
            (line_down, line_up) = (Counter::default(), Counter::default());
            line_counted = Some(seen.line_counted);
        }
        let line = Used {
            down: line_down.take(seen.wan_rx),
            up: line_up.take(seen.wan_tx),
        };

        // Devices.
        // The pretend network is complete at once; a real one takes a while
        // to show everything that was already there.
        let settle = if shared.system.is_demo() {
            8
        } else {
            SETTLE_SECS
        };
        let settling = now.saturating_sub(born) < settle;
        // Taken before the registry: `stage::message` locks them the other way round.
        let ruled: BTreeSet<String> = stage::ruled(&shared);
        let (update, tidied): (Update, Update) = {
            let mut registry = shared.registry.lock().unwrap();
            let update = registry.update(&seen.hosts, now, dt, settling);
            (update, registry.tidy(now, &|key| ruled.contains(key)))
        };
        // The database is written with only `usage` held.
        let (line_today, line_period) = {
            let mut usage = shared.usage.lock().unwrap();
            if usage.stale(date, period.start) {
                usage.roll(&shared.db, date, period.start);
            }
            for (mac, used) in &update.used {
                usage.add(mac, *used);
            }
            usage.add_line(line);
            if tick % FLUSH_EVERY == 0 {
                usage.flush(&shared.db);
            }
            usage.line()
        };
        let mut devices = {
            let registry = shared.registry.lock().unwrap();
            let usage = shared.usage.lock().unwrap();
            registry.list(|mac| usage.of(mac))
        };
        // Forgotten last: a record folded away this time may also be in `update.save`.
        for stored in update.save.iter().chain(&tidied.save) {
            shared.db.save_device(stored);
        }
        for key in &tidied.forget {
            shared.db.forget_device(key);
        }
        // A device with rules that has a new address needs them on it too.
        let mut readdressed = update.readdressed.iter().chain(&tidied.readdressed);
        if readdressed.any(|key| config.rule_for(key).is_some()) {
            stage::reapply(&shared).await;
        }
        for name in &update.joined {
            shared.emit(format!("{name} joined the network for the first time."));
        }

        // The internet connection.
        let primed = tick > 0;
        dropped.add(seen.dropped);
        let wan = seen
            .links
            .iter()
            .find(|link| link.name == render::wan_dev(&config));
        let address = wan
            .map(|link| link.address.split('/').next().unwrap_or("").to_owned())
            .unwrap_or_default();
        let (latency_ms, loss) = {
            let line = shared.line.lock().unwrap();
            (line.latency_ms, line.loss())
        };
        let internet = Internet {
            up: wan.is_some_and(|link| link.up) && !address.is_empty(),
            address,
            gateway: String::new(),
            latency_ms,
            loss,
            down: line.down as f64 / dt,
            up_rate: line.up as f64 / dt,
            today_down: line_today.down,
            today_up: line_today.up,
            period_down: line_period.down,
            period_up: line_period.up,
        };
        if render::active(&config) && was_up.is_some_and(|was| was != internet.up) {
            shared.emit(if internet.up {
                "The internet connection is back."
            } else {
                "The internet connection went down."
            });
        }
        was_up = Some(internet.up);

        // VPN devices, matched to their settings by key.
        let peers: Vec<PeerStatus> = config
            .vpn
            .peers
            .iter()
            .filter_map(|peer| {
                let live = seen
                    .peers
                    .iter()
                    .find(|p| p.public_key == peer.public_key)?;
                Some(PeerStatus {
                    id: peer.id,
                    endpoint: live.endpoint.clone(),
                    last_seen: live.last_seen,
                    today: live.rx + live.tx,
                })
            })
            .collect();
        let now_connected: Vec<u32> = peers
            .iter()
            .filter(|p| now.saturating_sub(p.last_seen) < 180)
            .map(|p| p.id)
            .collect();
        if primed {
            for id in now_connected.iter().filter(|id| !connected.contains(id)) {
                if let (Some(peer), Some(status)) = (
                    config.vpn.peers.iter().find(|p| p.id == *id),
                    peers.iter().find(|p| p.id == *id),
                ) {
                    shared.emit(format!(
                        "{} connected to the VPN from {}.",
                        peer.name, status.endpoint
                    ));
                }
            }
        }
        connected = now_connected;

        // Names looked up.
        let dns = {
            let names: std::collections::HashMap<&str, &str> = devices
                .iter()
                .map(|device| (device.ip.as_str(), device.name.as_str()))
                .collect();
            let name_of = |ip: &str| names.get(ip).map_or(ip, |name| name).to_owned();
            let mut dns = shared.dns.lock().unwrap();
            dns.roll(today);
            if shared.system.is_demo() {
                demo_lookups(&mut dns, tick, now);
            } else {
                dns.read(&shared.run.join("dns.log"), now, &name_of);
            }
            beacon_proto::net::DnsStats {
                queries: dns.queries,
                blocked: dns.blocked,
                listed: shared
                    .db
                    .get(LISTED_KEY)
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0),
                lists_updated: shared
                    .db
                    .get(LISTS_UPDATED_KEY)
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0),
            }
        };

        // The data budget, and whom it holds back.
        let mut status = budget::status(
            &config.budget,
            period,
            figure.as_ref(),
            line_period.total(),
            line_today.total(),
            date,
            budget::released(&shared.db, date),
        );
        if let Some(status) = &mut status {
            status.login = shared.login.status.lock().unwrap().clone();
        }
        let spared = budget::spared(&config, &devices, &seen.links);
        let mut enforced = budget::enforce(&config, status.as_ref(), &devices, &spared);
        if budget::holds_changed(&shared.db, &enforced) {
            shared.emit(budget::news(&config, status.as_ref(), &enforced));
        }
        // Bedtimes, by the clock, are paused the same way.
        enforced
            .paused
            .extend(asleep(&config, local.hour() * 60 + local.minute()));
        // Holds name a device by its first address; they cover every one it
        // has used. `spread` also sorts and drops repeats.
        {
            let registry = shared.registry.lock().unwrap();
            enforced.paused = registry.spread(std::mem::take(&mut enforced.paused));
            enforced.slowed = registry.spread(std::mem::take(&mut enforced.slowed));
        }
        if render::active(&config) {
            // Not while settings are being applied: a reload in between would
            // empty the sets after they were filled.
            let _applying = shared.applying.lock().await;
            let changed = shared.enforced_sent.lock().unwrap().as_ref() != Some(&enforced);
            // Recorded only once the firewall has them, so a failure is tried again.
            if changed && shared.system.set_enforced(&enforced).await {
                *shared.enforced_sent.lock().unwrap() = Some(enforced.clone());
            }
        }
        for device in &mut devices {
            device.held = enforced.held(&device.mac);
        }

        for name in shared.system.supervise().await {
            shared.emit(format!("{name} had stopped and was started again."));
        }

        let mut snapshot = Snapshot {
            host: std::fs::read_to_string("/proc/sys/kernel/hostname")
                .map(|s| s.trim().to_owned())
                .unwrap_or_default(),
            uptime_secs: started.elapsed().as_secs(),
            internet,
            links: seen.links,
            devices,
            dns,
            firewall: FirewallStats {
                dropped: dropped.today,
                connections: seen.connections,
            },
            peers,
            alerts: Vec::new(),
            budget: status,
        };
        let root = match &shared.system {
            crate::system::System::Real(real) => real.is_root(),
            crate::system::System::Demo(_) => true,
        };
        let found = evaluate(
            &snapshot,
            &config,
            &tools,
            shared.system.is_demo(),
            root,
            metered,
        );
        let (current, change) = shared.alerts.apply(found, now);
        for alert in &change.raised {
            // A new device already made an event when it joined.
            if !alert.key.starts_with("new:") {
                shared.emit(alert.text.clone());
            }
            shared.notify("Beacon alert", &alert.text, alert.level);
        }
        for alert in change
            .resolved
            .iter()
            .filter(|a| !a.key.starts_with("new:"))
        {
            shared.emit(format!("Resolved: {}", alert.text));
        }
        snapshot.alerts = current;

        if tick % SAMPLE_EVERY == 0 && primed {
            shared.db.add_sample(&HistoryPoint {
                time: now,
                down: megabits(snapshot.internet.down),
                up: megabits(snapshot.internet.up_rate),
                latency_ms: snapshot.internet.latency_ms,
                devices: snapshot.devices.iter().filter(|d| d.online).count() as f32,
            });
        }
        shared.snapshot.send_replace(snapshot);
        tick += 1;
        tokio::time::sleep(OBSERVE_EVERY).await;
    }
}

/// Pretend lookups, so the demo's DNS figures move.
fn demo_lookups(dns: &mut crate::dnslog::DnsLog, tick: u64, now: u64) {
    const NAMES: [(&str, bool); 8] = [
        ("api.lgtvsdp.com", false),
        ("doubleclick.net", true),
        ("github.com", false),
        ("google-analytics.com", true),
        ("jellyfin.lan", false),
        ("time.cloudflare.com", false),
        ("graph.facebook.com", true),
        ("fonts.gstatic.com", false),
    ];
    const CLIENTS: [&str; 4] = [
        "192.168.1.42",
        "192.168.1.20",
        "192.168.1.61",
        "192.168.1.77",
    ];
    let mut text = String::new();
    for step in 0..4 {
        let (name, blocked) = NAMES[((tick * 5 + step * 3) % 8) as usize];
        let client = CLIENTS[((tick + step) % 4) as usize];
        text.push_str(&format!(
            "Nov 15 09:00:00 dnsmasq[1]: query[A] {name} from {client}\n"
        ));
        if blocked {
            text.push_str(&format!(
                "Nov 15 09:00:00 dnsmasq[1]: config {name} is 0.0.0.0\n"
            ));
        }
    }
    dns.feed(&text, now, &|ip| ip.to_owned());
}

/// Times the round trip to the internet every few seconds.
pub async fn latency_loop(shared: Arc<Shared>) {
    loop {
        let (active, target) = {
            let stage = shared.stage.lock().unwrap();
            let target = stage
                .applied
                .dns
                .upstream
                .iter()
                .find(|server| server.parse::<std::net::Ipv4Addr>().is_ok())
                .cloned()
                .unwrap_or_else(|| "1.1.1.1".into());
            (render::active(&stage.applied), target)
        };
        if active {
            let reply = shared.system.ping(&target).await;
            shared.line.lock().unwrap().note(reply);
        }
        tokio::time::sleep(PING_EVERY).await;
    }
}

/// Fetches the blocklists now. Says what happened as an event.
pub async fn update_lists(shared: &Arc<Shared>) {
    let config = shared.stage.lock().unwrap().applied.clone();
    let file = shared.run.join("blocklist.conf");
    let wanted = !blocklist::sources(&config).is_empty();
    if shared.system.is_demo() {
        let names = if wanted { "214880" } else { "0" };
        shared.db.set(LISTED_KEY, names);
        shared
            .db
            .set(LISTS_UPDATED_KEY, &beacon_kit::now().to_string());
        return;
    }
    let built = tokio::task::spawn_blocking(move || blocklist::build(&config, &file)).await;
    match built {
        Ok(Ok((count, changed, failed))) => {
            shared.db.set(LISTED_KEY, &count.to_string());
            shared
                .db
                .set(LISTS_UPDATED_KEY, &beacon_kit::now().to_string());
            if !changed {
                // Same names as before: leave the DNS server running.
                return;
            }
            shared.system.reload_dns().await;
            if wanted {
                shared.emit(format!("Blocklists updated: {count} names."));
            }
            for message in failed {
                shared.emit(format!("A blocklist could not be fetched. {message}"));
            }
        }
        Ok(Err(message)) => shared.emit(format!(
            "The blocklists could not be fetched, so the earlier ones stay. {message}"
        )),
        Err(_) => {}
    }
}

/// Refreshes the blocklists daily, and at once when the choice of lists changes.
pub async fn lists_loop(shared: Arc<Shared>) {
    // Give the network a moment after start.
    tokio::time::sleep(Duration::from_secs(5)).await;
    loop {
        update_lists(&shared).await;
        tokio::select! {
            () = tokio::time::sleep(LISTS_EVERY) => {}
            () = shared.lists_changed.notified() => {}
        }
    }
}

/// Tells the dynamic-name provider when the internet address changes.
pub async fn ddns_loop(shared: Arc<Shared>) {
    loop {
        tokio::time::sleep(Duration::from_secs(20)).await;
        let ddns = shared.stage.lock().unwrap().applied.ddns.clone();
        let address = shared.snapshot.borrow().internet.address.clone();
        let stale = shared.db.get(DDNS_KEY).as_deref() != Some(address.as_str());
        if ddns.enabled && !address.is_empty() && stale && !shared.system.is_demo() {
            let url = ddns.url.replace("{ip}", &address);
            let sent = tokio::task::spawn_blocking(move || {
                let agent: ureq::Agent = ureq::Agent::config_builder()
                    .timeout_global(Some(Duration::from_secs(20)))
                    .build()
                    .into();
                agent.get(&url).call().map(drop).map_err(|e| e.to_string())
            })
            .await;
            match sent {
                Ok(Ok(())) => {
                    shared.db.set(DDNS_KEY, &address);
                    shared.emit(format!("{} now points at {address}.", ddns.hostname));
                }
                Ok(Err(message)) => {
                    // The message may hold the update address with its token.
                    let _ = message;
                    shared.emit(format!(
                        "{} could not be updated. Check the update address.",
                        ddns.hostname
                    ));
                }
                Err(_) => {}
            }
        }
        tokio::time::sleep(DDNS_EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use beacon_proto::net::Device;

    fn router() -> Config {
        let mut config = Config::default();
        config.wan.iface = "enp1s0".into();
        config.lan.ifaces = vec!["enp2s0".into()];
        config
    }

    #[test]
    fn bedtime_can_cross_midnight() {
        let mut config = router();
        let rule = config.rule_mut("aa:bb:cc:00:11:22");
        rule.bedtime = true;
        let at = |h: u32, m: u32| asleep(&config, h * 60 + m).len();
        assert_eq!(
            [at(22, 59), at(23, 0), at(3, 0), at(6, 59), at(7, 0)],
            [0, 1, 1, 1, 0]
        );

        let mut config = router();
        let rule = config.rule_mut("aa:bb:cc:00:11:22");
        rule.bedtime = true;
        rule.bed_from = "13:00".into();
        rule.bed_to = "14:30".into();
        assert_eq!(asleep(&config, 13 * 60 + 15).len(), 1);
        assert!(asleep(&config, 15 * 60).is_empty());
        // Without the switch the times mean nothing.
        config.devices[0].bedtime = false;
        assert!(asleep(&config, 13 * 60 + 15).is_empty());
    }

    #[test]
    fn interfaces_get_their_roles() {
        let mut config = router();
        config.wifi.enabled = true;
        config.wifi.iface = "wlan0".into();
        let mut links: Vec<Link> = ["enp1s0", "enp2s0", "br-lan", "wlan0", "wg0", "docker0"]
            .iter()
            .map(|name| Link {
                name: name.to_string(),
                ..Link::default()
            })
            .collect();
        roles(&mut links, &config);
        let got: Vec<Role> = links.iter().map(|l| l.role).collect();
        assert_eq!(
            got,
            [
                Role::Internet,
                Role::Home,
                Role::Home,
                Role::Wifi,
                Role::Vpn,
                Role::Other
            ]
        );
    }

    #[test]
    fn alerts_say_what_needs_attention() {
        let tools = vec![Tool {
            name: "hostapd".into(),
            needed_for: "Wi-Fi".into(),
            found: false,
        }];
        // Not set up yet: one calm note, no alarm about the internet.
        let found = evaluate(
            &Snapshot::default(),
            &Config::default(),
            &tools,
            true,
            true,
            true,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].key.as_str(), found[0].level),
            ("setup", Level::Info)
        );

        let mut config = router();
        config.wifi.enabled = true;
        let mut snapshot = Snapshot::default();
        snapshot.devices.push(Device {
            mac: "24:6f:28:3f:a2:c8".into(),
            name: "espressif-3fa2".into(),
            is_new: true,
            ..Device::default()
        });
        let found = evaluate(&snapshot, &config, &tools, false, false, true);
        let keys: Vec<&str> = found.iter().map(|a| a.key.as_str()).collect();
        // Worst first.
        assert_eq!(
            keys,
            ["internet", "tool:hostapd", "root", "new:24:6f:28:3f:a2:c8"]
        );

        snapshot.internet.up = true;
        snapshot.internet.loss = 35.0;
        let found = evaluate(&snapshot, &config, &[], true, true, true);
        assert!(found
            .iter()
            .any(|a| a.key == "loss" && a.text.contains("35%")));
    }

    #[test]
    fn the_data_budget_and_the_meter_raise_alerts() {
        use beacon_proto::net::BudgetStatus;
        let mut config = router();
        config.budget.enabled = true;
        let mut snapshot = Snapshot::default();
        snapshot.internet.up = true;
        let keys = |snapshot: &Snapshot, config: &Config, metered: bool| -> Vec<(String, Level)> {
            evaluate(snapshot, config, &[], false, true, metered)
                .into_iter()
                .filter(|a| a.key != "loss")
                .map(|a| (a.key, a.level))
                .collect()
        };
        assert!(keys(&snapshot, &config, true).is_empty());
        assert_eq!(
            keys(&snapshot, &config, false),
            [("meter".to_owned(), Level::Warn)]
        );
        // With limits in place, the missing meter means downloads are not held to them.
        let mut limited = config.clone();
        limited.qos.default_limit_mbit = 20;
        let found = evaluate(&snapshot, &limited, &[], false, true, false);
        assert!(found[0].text.contains("not being counted or limited"));

        let gb = budget::GB;
        snapshot.budget = Some(BudgetStatus {
            allowance: 100 * gb,
            used: 85 * gb,
            today_used: 3 * gb,
            today_share: 2 * gb,
            heavy_day: true,
            state: BudgetState::Warn,
            ..BudgetStatus::default()
        });
        let found = evaluate(&snapshot, &config, &[], false, true, true);
        assert_eq!(
            found
                .iter()
                .map(|a| (a.key.as_str(), a.level))
                .collect::<Vec<_>>(),
            [("budget", Level::Warn), ("budget:pace", Level::Warn)]
        );
        assert!(found[0]
            .text
            .contains("85% of the data budget is used: 85.0 GB of 100.0 GB"));
        // Without a heavy day, only the share used is said.
        snapshot.budget.as_mut().unwrap().heavy_day = false;
        assert_eq!(
            keys(&snapshot, &config, true),
            [("budget".to_owned(), Level::Warn)]
        );
        // Spent is critical.
        let status = snapshot.budget.as_mut().unwrap();
        status.used = 100 * gb;
        status.state = BudgetState::Spent;
        assert_eq!(
            keys(&snapshot, &config, true),
            [("budget".to_owned(), Level::Critical)]
        );
    }

    #[test]
    fn daily_sums_survive_counter_resets() {
        let mut daily = Daily::default();
        // The first reading only sets the starting point.
        daily.add(1000);
        assert_eq!(daily.today, 0);
        daily.add(1500);
        daily.add(200);
        assert_eq!(daily.today, 700);
    }

    #[test]
    fn loss_is_a_share_of_recent_pings() {
        let mut line = Line::default();
        assert_eq!(line.loss(), 0.0);
        for reply in [Some(10.0), None, Some(12.0), Some(11.0)] {
            line.note(reply);
        }
        assert_eq!(line.loss(), 25.0);
        assert_eq!(line.latency_ms, Some(11.0));
    }
}
