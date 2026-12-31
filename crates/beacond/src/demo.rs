//! A pretend home network, so Beacon can be tried on any machine. It
//! reacts to the settings: blocked devices go quiet, switching Wi-Fi off
//! takes the wireless devices away.

use std::sync::Mutex;

use beacon_proto::net::{
    Action, Config, Forward, Link, Medium, Peer, Proto, Record, Rule, Tunnel, Used, Zone,
    LAN_BRIDGE, VPN_IFACE,
};
use chrono::{Datelike, NaiveDate};

use crate::budget;
use crate::db::{Db, Store};
use crate::keys;
use crate::observe::{Host, Observed, PeerSeen};
use crate::render::Enforced;
use crate::usage::{day_key, LINE};

/// Seconds between two observations; traffic is simulated for that long.
const STEP_SECS: f64 = 2.0;

struct Sim {
    host: Host,
    /// Typical download in bytes per second.
    rate: f64,
    /// The observation at which it first shows up.
    joins: u64,
    away: bool,
}

struct State {
    tick: u64,
    sims: Vec<Sim>,
    wan_rx: u64,
    wan_tx: u64,
    dropped: u64,
    enforced: Enforced,
}

pub struct Demo {
    state: Mutex<State>,
}

/// A number from 0 to 1 that looks random but is the same every run.
fn noise(tick: u64, salt: u64) -> f64 {
    ((tick
        .wrapping_mul(7919)
        .wrapping_add(salt.wrapping_mul(104_729)))
        % 1000) as f64
        / 1000.0
}

fn sim(
    mac: &str,
    ip: &str,
    name: &str,
    vendor: &str,
    medium: Medium,
    mbit: f64,
    joins: u64,
) -> Sim {
    Sim {
        host: Host {
            mac: mac.into(),
            ip: ip.into(),
            hostname: name.into(),
            vendor: vendor.into(),
            medium,
            signal: match medium {
                Medium::Wifi5 => Some(-52),
                Medium::Wifi2 => Some(-67),
                _ => None,
            },
            down_total: Some(0),
            up_total: Some(0),
            ..Host::default()
        },
        rate: mbit * 125_000.0,
        joins,
        away: false,
    }
}

/// The pretend devices.
fn sims() -> Vec<Sim> {
    let mut sims = vec![
        sim(
            "a8:23:fe:91:0c:5e",
            "192.168.1.42",
            "lgwebostv",
            "LG Electronics",
            Medium::Wifi5,
            38.0,
            0,
        ),
        sim(
            "54:e1:ad:7c:22:10",
            "192.168.1.20",
            "thinkpad",
            "Lenovo",
            Medium::Cable,
            14.0,
            0,
        ),
        sim(
            "d4:5d:64:1a:90:10",
            "192.168.1.10",
            "homeserver",
            "ASUSTek Computer",
            Medium::Cable,
            9.0,
            0,
        ),
        sim(
            "3c:28:6d:12:9f:01",
            "192.168.1.61",
            "Pixel-9",
            "Google",
            Medium::Wifi5,
            3.0,
            0,
        ),
        sim(
            "44:17:93:5a:be:80",
            "192.168.1.80",
            "doorcam",
            "Hangzhou Hikvision",
            Medium::Wifi2,
            1.5,
            0,
        ),
        sim(
            "00:1b:a9:44:07:30",
            "192.168.1.30",
            "BRN001BA9440730",
            "Brother Industries",
            Medium::Cable,
            0.01,
            0,
        ),
        sim(
            "48:b0:2d:66:31:77",
            "192.168.1.77",
            "kitchen-speaker",
            "Sonos",
            Medium::Wifi2,
            0.4,
            0,
        ),
        sim(
            "f0:18:98:0a:55:c2",
            "192.168.1.63",
            "iPad",
            "Apple",
            Medium::Wifi5,
            0.0,
            0,
        ),
        sim(
            "98:b6:e9:21:d0:4f",
            "192.168.1.64",
            "Switch",
            "Nintendo",
            Medium::Wifi5,
            0.0,
            0,
        ),
        // Arrives a little after start, to show what a new device looks like.
        sim(
            "24:6f:28:3f:a2:c8",
            "192.168.1.93",
            "espressif-3fa2",
            "Espressif",
            Medium::Wifi2,
            0.05,
            12,
        ),
    ];
    sims[7].away = true;
    sims[8].away = true;
    sims
}

impl Demo {
    pub fn new() -> Demo {
        Demo {
            state: Mutex::new(State {
                tick: 0,
                sims: sims(),
                wan_rx: 0,
                wan_tx: 0,
                dropped: 290,
                enforced: Enforced::default(),
            }),
        }
    }

    pub fn observe(&self, config: &Config) -> Observed {
        let mut state = self.state.lock().unwrap();
        state.tick += 1;
        let tick = state.tick;
        let enforced = state.enforced.clone();
        let (mut rx, mut tx) = (0u64, 0u64);
        let mut hosts = Vec::new();
        for (index, sim) in state.sims.iter_mut().enumerate() {
            if sim.joins > tick {
                continue;
            }
            let wireless = matches!(sim.host.medium, Medium::Wifi2 | Medium::Wifi5);
            let rule = config.rule_for(&sim.host.mac);
            sim.host.online = !sim.away && (!wireless || config.wifi.enabled);
            if let Some(ip) = rule
                .map(|r| r.fixed_ip.as_str())
                .filter(|ip| !ip.is_empty())
            {
                sim.host.ip = ip.to_owned();
            }
            let cut = rule.is_some_and(|r| r.blocked) || enforced.paused.contains(&sim.host.mac);
            if sim.host.online && !cut {
                let mut rate = sim.rate * (0.55 + 0.9 * noise(tick, index as u64));
                if let Some(limit) = speed_cap(config, &enforced, &sim.host.mac) {
                    rate = rate.min(f64::from(limit) * 125_000.0);
                }
                let down = (rate * STEP_SECS) as u64;
                sim.host.down_total = sim.host.down_total.map(|total| total + down);
                sim.host.up_total = sim.host.up_total.map(|total| total + down / 8);
                rx += down;
                tx += down / 8;
            }
            hosts.push(sim.host.clone());
        }
        state.wan_rx += rx;
        state.wan_tx += tx;
        if tick % 4 == 0 {
            state.dropped += 1 + (noise(tick, 99) * 3.0) as u64;
        }

        let link = |name: &str, up: bool, wireless: bool, speed: Option<u32>, address: &str| Link {
            name: name.into(),
            up,
            wireless,
            speed_mbit: speed,
            mac: format!("d4:5d:64:1a:90:{:02x}", name.len()),
            address: address.into(),
            ..Link::default()
        };
        let mut links = vec![
            link("enp1s0", true, false, Some(1000), "203.0.113.7/24"),
            link("enp2s0", true, false, Some(1000), ""),
            link("enp3s0", false, false, None, ""),
            link("wlan0", config.wifi.enabled, true, None, ""),
            link(
                LAN_BRIDGE,
                true,
                false,
                None,
                &format!("{}/{}", config.lan.address, config.lan.prefix),
            ),
        ];
        let mut peers = Vec::new();
        if config.vpn.enabled {
            links.push(link(
                VPN_IFACE,
                true,
                false,
                None,
                &format!("{}/24", config.vpn.address),
            ));
            // The first device is out and about; the others are at rest.
            for (index, peer) in config.vpn.peers.iter().filter(|p| p.enabled).enumerate() {
                let connected = index == 0;
                peers.push(PeerSeen {
                    public_key: peer.public_key.clone(),
                    endpoint: if connected {
                        "198.51.100.80".into()
                    } else {
                        String::new()
                    },
                    last_seen: if connected {
                        beacon_kit::now() - tick % 90
                    } else {
                        beacon_kit::now().saturating_sub(3 * 86_400)
                    },
                    rx: if connected { tick * 40_000 } else { 0 },
                    tx: if connected { tick * 310_000 } else { 0 },
                });
            }
        }
        Observed {
            links,
            hosts,
            wan_rx: state.wan_rx,
            wan_tx: state.wan_tx,
            line_counted: true,
            line_queued: false,
            metered: true,
            connections: 1100 + (noise(tick, 7) * 300.0) as u64,
            dropped: state.dropped,
            peers,
        }
    }

    pub fn apply(&self, _config: &Config) -> Vec<String> {
        vec!["Demo mode: the settings were checked and saved. Nothing real was changed.".into()]
    }

    pub fn set_enforced(&self, enforced: &Enforced) {
        self.state.lock().unwrap().enforced = enforced.clone();
    }

    pub fn ping(&self) -> Option<f32> {
        let tick = self.state.lock().unwrap().tick;
        Some(10.5 + (noise(tick, 3) * 4.0) as f32)
    }
}

/// Fills an empty usage history with the period so far, so the data budget
/// has something to show: each device busy for about ten minutes a day.
pub fn seed_usage(db: &Db, config: &Config, today: NaiveDate) {
    const BUSY_SECS: f64 = 600.0;
    /// The router itself: blocklists, updates, the VPN.
    const ROUTER: Used = Used {
        down: 300 << 20,
        up: 60 << 20,
    };
    if !db.usage_between(0, u32::MAX).is_empty() {
        return;
    }
    let start = budget::period(config.budget.reset_day, None, today).start;
    for day in start.iter_days().take_while(|day| *day < today) {
        let mut line = ROUTER;
        for (index, sim) in sims().iter().enumerate() {
            let busy = BUSY_SECS * (0.6 + 0.8 * noise(day.ordinal().into(), index as u64));
            let down = (sim.rate * busy) as u64;
            let used = Used { down, up: down / 8 };
            if used != Used::default() {
                db.save_usage(day_key(day), &sim.host.mac, used);
                line += used;
            }
        }
        db.save_usage(day_key(day), LINE, line);
    }
}

/// The slowest a pretend device's downloads may go, in Mb/s, as the rules
/// would have it: its own limit, else the house default unless it is
/// unlimited, and the data budget's slowing on top.
fn speed_cap(config: &Config, enforced: &Enforced, mac: &str) -> Option<u32> {
    let rule = config.rule_for(mac);
    let own = match rule.and_then(|rule| rule.own_limit()) {
        Some((down, _)) => Some(down),
        None if rule.is_some_and(|rule| rule.unlimited) => None,
        None => Some(config.qos.default_limit_mbit).filter(|mbit| *mbit > 0),
    };
    let slow = enforced
        .slowed
        .iter()
        .any(|slowed| slowed == mac)
        .then_some(config.budget.slow_mbit);
    own.into_iter().chain(slow).min()
}

/// Settings for the pretend network, so the demo opens on a working router.
pub fn sample_config() -> Config {
    let mut config = Config::default();
    config.wan.iface = "enp1s0".into();
    config.lan.ifaces = vec!["enp2s0".into(), "enp3s0".into()];
    config.wifi.enabled = true;
    config.wifi.iface = "wlan0".into();
    config.wifi.password = "correct-horse-battery".into();
    config.wifi.country = "DE".into();
    config.dns.block_ads = true;
    config.dns.records = vec![
        Record {
            name: "nas.lan".into(),
            ip: "192.168.1.10".into(),
        },
        Record {
            name: "jellyfin.lan".into(),
            ip: "192.168.1.10".into(),
        },
    ];
    config.firewall.forwards = vec![
        Forward {
            id: 1,
            name: "Web, to the home server".into(),
            proto: Proto::Tcp,
            port: 443,
            to: "192.168.1.10".into(),
            to_port: 443,
            enabled: true,
        },
        Forward {
            id: 2,
            name: "Game console".into(),
            proto: Proto::Both,
            port: 3074,
            to: "192.168.1.64".into(),
            to_port: 3074,
            enabled: true,
        },
    ];
    config.firewall.rules = vec![Rule {
        id: 3,
        name: "Door camera stays home".into(),
        action: Action::Drop,
        from: Zone::Home,
        to: Zone::Internet,
        source: "192.168.1.80".into(),
        enabled: true,
        ..Rule::default()
    }];
    let (private_key, public_key) = keys::pair();
    config.vpn.enabled = true;
    config.vpn.private_key = private_key;
    config.vpn.public_key = public_key;
    config.vpn.endpoint = "myhome.example.org".into();
    config.vpn.peers = vec![
        Peer {
            id: 4,
            name: "Pixel 9".into(),
            public_key: keys::pair().1,
            address: "10.8.0.2".into(),
            enabled: true,
        },
        Peer {
            id: 5,
            name: "Work laptop".into(),
            public_key: keys::pair().1,
            address: "10.8.0.3".into(),
            enabled: true,
        },
    ];
    config.budget.enabled = true;
    config.budget.allowance_gb = 250;
    // Filled in, and left off: the demo opens on an ordinary home.
    config.tunnel = Tunnel {
        name: "Dubai".into(),
        host: "203.0.113.24".into(),
        sni: "www.example.com".into(),
        id: "b831381d-6324-4d53-ad4f-8cda48b30811".into(),
        public_key: "jNXHt1yRo0vDuchQlIP6Z0ZvjT3KtzVI-T4E7RoLJS0".into(),
        short_id: "0123abcd".into(),
        ..Tunnel::default()
    };
    config.rule_mut("d4:5d:64:1a:90:10").fixed_ip = "192.168.1.10".into();
    config.rule_mut("a8:23:fe:91:0c:5e").fixed_ip = "192.168.1.42".into();
    crate::validate::check(config).expect("the sample settings are valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_configuration_is_valid() {
        let config = sample_config();
        assert_eq!(crate::validate::check(config.clone()).unwrap(), config);
    }

    #[test]
    fn the_period_so_far_is_seeded_once() {
        let db = Db::in_memory(crate::db::MIGRATIONS);
        let config = sample_config();
        let today = NaiveDate::from_ymd_opt(2026, 11, 30).unwrap();
        seed_usage(&db, &config, today);
        let seeded = db.usage_between(20261101, 20261130);
        let line = seeded[LINE].total();
        let devices: u64 = seeded
            .iter()
            .filter(|(who, _)| *who != LINE)
            .map(|(_, used)| used.total())
            .sum();
        assert!(line > devices && devices > 0);
        // Most of the allowance, not all of it.
        assert!((100 << 30..250 << 30).contains(&line), "{line}");
        // Nothing for today, which the demo counts live, and nothing twice.
        assert!(db.usage_between(20261130, 20261201).is_empty());
        seed_usage(&db, &config, today);
        assert_eq!(db.usage_between(20261101, 20261130)[LINE].total(), line);
    }

    #[test]
    fn limits_and_holds_shape_the_pretend_traffic() {
        let mut config = sample_config();
        let tv = "a8:23:fe:91:0c:5e";
        let nothing = Enforced::default();
        assert_eq!(speed_cap(&config, &nothing, tv), None);
        config.qos.default_limit_mbit = 20;
        assert_eq!(speed_cap(&config, &nothing, tv), Some(20));
        config.rule_mut(tv).limit_mbit = 50;
        assert_eq!(speed_cap(&config, &nothing, tv), Some(50));
        let slowed = Enforced {
            slowed: vec![tv.into()],
            ..Enforced::default()
        };
        assert_eq!(speed_cap(&config, &slowed, tv), Some(2));
        config.rule_mut(tv).limit_mbit = 0;
        config.rule_mut(tv).unlimited = true;
        assert_eq!(speed_cap(&config, &nothing, tv), None);

        // A paused device goes quiet; a slowed one stays under its speed.
        let demo = Demo::new();
        let config = sample_config();
        let total = |seen: &Observed| {
            seen.hosts
                .iter()
                .find(|h| h.mac == tv)
                .unwrap()
                .down_total
                .unwrap()
        };
        let first = total(&demo.observe(&config));
        demo.set_enforced(&slowed);
        let second = total(&demo.observe(&config));
        assert!(second - first <= 2 * 125_000 * STEP_SECS as u64);
        demo.set_enforced(&Enforced {
            paused: vec![tv.into()],
            ..Enforced::default()
        });
        assert_eq!(total(&demo.observe(&config)), second);
    }

    #[test]
    fn blocking_a_device_stops_its_traffic() {
        let demo = Demo::new();
        let mut config = sample_config();
        let tv = "a8:23:fe:91:0c:5e";
        let total = |seen: &Observed| {
            seen.hosts
                .iter()
                .find(|h| h.mac == tv)
                .unwrap()
                .down_total
                .unwrap()
        };
        let first = total(&demo.observe(&config));
        let second = total(&demo.observe(&config));
        assert!(second > first);
        config.rule_mut(tv).blocked = true;
        assert_eq!(total(&demo.observe(&config)), second);
    }

    #[test]
    fn a_new_device_joins_later_and_wifi_off_takes_wireless_away() {
        let demo = Demo::new();
        let mut config = sample_config();
        assert_eq!(demo.observe(&config).hosts.len(), 9);
        for _ in 0..12 {
            demo.observe(&config);
        }
        let seen = demo.observe(&config);
        assert_eq!(seen.hosts.len(), 10);
        assert_eq!(seen.hosts.iter().filter(|h| h.online).count(), 8);
        config.wifi.enabled = false;
        // Only the three cabled devices stay.
        assert_eq!(
            demo.observe(&config)
                .hosts
                .iter()
                .filter(|h| h.online)
                .count(),
            3
        );
    }
}
