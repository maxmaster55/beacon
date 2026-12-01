//! The devices Beacon knows: what it has seen join, what the person named
//! them, and how much each is using.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use beacon_proto::net::{Device, Medium, Used};

use crate::db::Stored;
use crate::observe::Host;
use crate::usage::Counter;

/// How long a device may stay unseen before its record is written, so a
/// restart does not lose much. Its address or name changing writes at once.
const SAVE_EVERY_SECS: u64 = 300;

struct Known {
    stored: Stored,
    vendor: String,
    online: bool,
    medium: Medium,
    signal: Option<i32>,
    /// The kernel's counters, turned into what each observation added.
    down_count: Counter,
    up_count: Counter,
    down: f64,
    up: f64,
    saved_at: u64,
}

/// What one observation changed.
#[derive(Default)]
pub struct Update {
    /// Names of devices never seen before.
    pub joined: Vec<String>,
    /// Records to write to the database.
    pub save: Vec<Stored>,
    /// What each device used since the last observation, by hardware address.
    pub used: Vec<(String, Used)>,
}

pub struct Registry {
    known: BTreeMap<String, Known>,
    vendors: Vendors,
}

/// Hardware-address prefixes and who they belong to, from the system's copy
/// of the IEEE registry when it has one.
#[derive(Default)]
pub struct Vendors(HashMap<[u8; 3], String>);

impl Vendors {
    pub fn load(extra: &Path) -> Vendors {
        let places = [
            extra,
            Path::new("/usr/share/hwdata/oui.txt"),
            Path::new("/usr/share/ieee-data/oui.txt"),
            Path::new("/var/lib/ieee-data/oui.txt"),
            Path::new("/usr/share/misc/oui.txt"),
        ];
        places
            .iter()
            .find_map(|path| std::fs::read_to_string(path).ok())
            .map(|text| Vendors::parse(&text))
            .unwrap_or_default()
    }

    /// Lines such as `28-6F-B9   (hex)\t\tNokia Shanghai Bell Co., Ltd.`.
    fn parse(text: &str) -> Vendors {
        let mut map = HashMap::new();
        for line in text.lines() {
            let Some((prefix, name)) = line.split_once("(hex)") else {
                continue;
            };
            let bytes: Vec<u8> = prefix
                .trim()
                .split('-')
                .filter_map(|part| u8::from_str_radix(part, 16).ok())
                .collect();
            if let [a, b, c] = bytes[..] {
                map.insert([a, b, c], name.trim().to_owned());
            }
        }
        Vendors(map)
    }

    /// Who made the device with this hardware address, or "".
    pub fn of(&self, mac: &str) -> String {
        let bytes: Vec<u8> = mac
            .split(':')
            .filter_map(|part| u8::from_str_radix(part, 16).ok())
            .collect();
        let [a, b, c, ..] = bytes[..] else {
            return String::new();
        };
        // Phones invent an address per network; the bit says so.
        if a & 0x02 != 0 {
            return "Private address".into();
        }
        self.0.get(&[a, b, c]).cloned().unwrap_or_default()
    }
}

/// A guess at what a device is, from what it calls itself and who made it.
fn kind(hostname: &str, vendor: &str) -> &'static str {
    let name = hostname.to_ascii_lowercase();
    let maker = vendor.to_ascii_lowercase();
    let named = |words: &[&str]| words.iter().any(|w| name.contains(w));
    let made = |words: &[&str]| words.iter().any(|w| maker.contains(w));
    if named(&[
        "phone", "pixel", "galaxy", "android", "ipad", "oneplus", "redmi",
    ]) {
        "phone"
    } else if named(&[
        "tv",
        "chromecast",
        "roku",
        "shield",
        "webos",
        "bravia",
        "firestick",
    ]) {
        "tv"
    } else if named(&["cam", "doorbell"]) || made(&["hikvision", "dahua", "reolink"]) {
        "camera"
    } else if named(&["print", "brn", "epson", "laserjet"]) || made(&["brother"]) {
        "printer"
    } else if named(&["switch", "playstation", "xbox", "ps4", "ps5", "steamdeck"])
        || made(&["nintendo"])
    {
        "console"
    } else if named(&["speaker", "echo", "homepod", "sonos", "nest"]) || made(&["sonos"]) {
        "speaker"
    } else if named(&["esp", "shelly", "tasmota", "sonoff", "tuya"]) || made(&["espressif", "tuya"])
    {
        "chip"
    } else if named(&["server", "nas", "pve", "proxmox", "truenas"]) {
        "server"
    } else if named(&["book", "thinkpad", "laptop", "desktop", "pc", "imac"]) {
        "laptop"
    } else {
        "device"
    }
}

impl Known {
    fn device(&self) -> Device {
        let stored = &self.stored;
        let named = !stored.name.is_empty();
        let name = if named {
            stored.name.clone()
        } else if !stored.hostname.is_empty() {
            stored.hostname.clone()
        } else if !stored.ip.is_empty() {
            stored.ip.clone()
        } else {
            "Unnamed device".into()
        };
        Device {
            mac: stored.mac.clone(),
            // Use over time is kept by `usage`; `Registry::list` adds it.
            name,
            named,
            hostname: stored.hostname.clone(),
            vendor: self.vendor.clone(),
            kind: kind(
                &format!("{} {}", stored.name, stored.hostname),
                &self.vendor,
            )
            .into(),
            ip: stored.ip.clone(),
            online: self.online,
            medium: self.medium,
            signal_dbm: self.signal.filter(|_| self.online),
            down: self.down,
            up: self.up,
            first_seen: stored.first_seen,
            last_seen: stored.last_seen,
            is_new: !stored.seen,
            ..Device::default()
        }
    }
}

impl Registry {
    pub fn new(stored: Vec<Stored>, vendors: Vendors) -> Registry {
        let known = stored
            .into_iter()
            .map(|stored| {
                let vendor = vendors.of(&stored.mac);
                let known = Known {
                    vendor,
                    online: false,
                    medium: Medium::Unknown,
                    signal: None,
                    down_count: Counter::default(),
                    up_count: Counter::default(),
                    down: 0.0,
                    up: 0.0,
                    saved_at: stored.last_seen,
                    stored,
                };
                (known.stored.mac.clone(), known)
            })
            .collect();
        Registry { known, vendors }
    }

    /// Takes in one observation made `dt` seconds after the last. While
    /// `settling`, devices that turn up are not announced as new: on first
    /// start everything is new, and that is not news.
    pub fn update(&mut self, hosts: &[Host], now: u64, dt: f64, settling: bool) -> Update {
        let mut update = Update::default();
        for known in self.known.values_mut() {
            known.online = false;
            known.down = 0.0;
            known.up = 0.0;
        }
        for host in hosts {
            let fresh = !self.known.contains_key(&host.mac);
            let known = self.known.entry(host.mac.clone()).or_insert_with(|| Known {
                stored: Stored {
                    mac: host.mac.clone(),
                    first_seen: now,
                    seen: settling,
                    ..Stored::default()
                },
                vendor: String::new(),
                online: false,
                medium: Medium::Unknown,
                signal: None,
                down_count: Counter::default(),
                up_count: Counter::default(),
                down: 0.0,
                up: 0.0,
                saved_at: 0,
            });
            if known.vendor.is_empty() {
                known.vendor = if host.vendor.is_empty() {
                    self.vendors.of(&host.mac)
                } else {
                    host.vendor.clone()
                };
            }
            let mut changed = fresh;
            if !host.hostname.is_empty() && host.hostname != known.stored.hostname {
                known.stored.hostname = host.hostname.clone();
                changed = true;
            }
            if !host.ip.is_empty() && host.ip != known.stored.ip {
                known.stored.ip = host.ip.clone();
                changed = true;
            }
            if host.medium != Medium::Unknown {
                known.medium = host.medium;
            }
            known.signal = host.signal;
            known.online = host.online;
            // A direction that could not be read leaves its counter alone.
            let used = Used {
                down: host
                    .down_total
                    .map_or(0, |total| known.down_count.take(total)),
                up: host.up_total.map_or(0, |total| known.up_count.take(total)),
            };
            if dt > 0.0 {
                known.down = used.down as f64 / dt;
                known.up = used.up as f64 / dt;
            }
            update.used.push((host.mac.clone(), used));
            if host.online {
                known.stored.last_seen = now;
            }
            if changed || now.saturating_sub(known.saved_at) >= SAVE_EVERY_SECS && host.online {
                known.saved_at = now;
                update.save.push(known.stored.clone());
            }
            if fresh && !settling {
                update.joined.push(known.device().name);
            }
        }
        update
    }

    /// Everything known: online first, then by name. `used` gives a
    /// device's use today and over the period, by hardware address.
    pub fn list(&self, used: impl Fn(&str) -> (Used, Used)) -> Vec<Device> {
        let mut devices: Vec<Device> = self
            .known
            .values()
            .map(|known| {
                let mut device = known.device();
                (device.today, device.period) = used(&device.mac);
                device
            })
            .collect();
        devices.sort_by(|a, b| {
            b.online
                .cmp(&a.online)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.mac.cmp(&b.mac))
        });
        devices
    }

    /// The device's name, or its hardware address if it is not known.
    pub fn name_of(&self, mac: &str) -> String {
        self.known
            .get(mac)
            .map_or_else(|| mac.to_owned(), |known| known.device().name)
    }

    pub fn ip_of(&self, mac: &str) -> Option<String> {
        self.known
            .get(mac)
            .map(|known| known.stored.ip.clone())
            .filter(|ip| !ip.is_empty())
    }

    /// Changes what is remembered about a device. `None` if it is not known.
    pub fn edit(&mut self, mac: &str, f: impl FnOnce(&mut Stored)) -> Option<Stored> {
        let known = self.known.get_mut(mac)?;
        f(&mut known.stored);
        Some(known.stored.clone())
    }

    /// Forgets a device that is away. False if it is online or unknown.
    pub fn forget(&mut self, mac: &str) -> bool {
        match self.known.get(mac) {
            Some(known) if !known.online => {
                self.known.remove(mac);
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(mac: &str, name: &str, down_total: u64) -> Host {
        Host {
            mac: mac.into(),
            ip: "192.168.1.42".into(),
            hostname: name.into(),
            online: true,
            medium: Medium::Wifi5,
            down_total: Some(down_total),
            up_total: Some(0),
            ..Host::default()
        }
    }

    const TV: &str = "a8:23:fe:91:0c:5e";

    fn list(registry: &Registry) -> Vec<Device> {
        registry.list(|_| Default::default())
    }

    #[test]
    fn vendors_come_from_the_registry_file() {
        let vendors = Vendors::parse(
            "OUI/MA-L\t\tOrganization\n\nA8-23-FE   (hex)\t\tLG Electronics\nA823FE     (base 16)\t\tLG Electronics\n",
        );
        assert_eq!(vendors.of(TV), "LG Electronics");
        assert_eq!(vendors.of("00:11:22:33:44:55"), "");
        // The second-lowest bit of the first byte marks an invented address.
        assert_eq!(vendors.of("da:a1:19:00:00:01"), "Private address");
    }

    #[test]
    fn first_start_is_quiet_then_new_devices_are_announced() {
        let mut registry = Registry::new(Vec::new(), Vendors::default());
        let update = registry.update(&[host(TV, "lgwebostv", 0)], 100, 2.0, true);
        assert!(update.joined.is_empty());
        assert_eq!(update.save.len(), 1);
        assert!(!list(&registry)[0].is_new);

        let update = registry.update(
            &[
                host(TV, "lgwebostv", 0),
                host("24:6f:28:3f:a2:c8", "espressif-3fa2", 0),
            ],
            200,
            2.0,
            false,
        );
        assert_eq!(update.joined, ["espressif-3fa2"]);
        let devices = list(&registry);
        let fresh = devices
            .iter()
            .find(|d| d.hostname == "espressif-3fa2")
            .unwrap();
        assert!(fresh.is_new && fresh.kind == "chip" && fresh.first_seen == 200);
    }

    #[test]
    fn totals_become_rates_and_what_each_used() {
        let mut registry = Registry::new(Vec::new(), Vendors::default());
        let update = registry.update(&[host(TV, "tv", 1_000_000)], 100, 2.0, true);
        // What was counted before the first look is not news.
        assert_eq!(update.used, [(TV.to_owned(), Used::default())]);
        let update = registry.update(&[host(TV, "tv", 3_000_000)], 102, 2.0, true);
        assert_eq!(list(&registry)[0].down, 1_000_000.0);
        assert_eq!(update.used[0].1.down, 2_000_000);
        // The rules were reloaded and the counter began again.
        let update = registry.update(&[host(TV, "tv", 500)], 104, 2.0, true);
        assert_eq!(update.used[0].1.down, 500);
        // A reading that failed is no reading: it must not make the next
        // one look like the whole counter is new.
        let failed = Host {
            down_total: None,
            ..host(TV, "tv", 0)
        };
        let update = registry.update(&[failed], 106, 2.0, true);
        assert_eq!(update.used[0].1, Used::default());
        let update = registry.update(&[host(TV, "tv", 900)], 108, 2.0, true);
        assert_eq!(update.used[0].1.down, 400);
    }

    #[test]
    fn a_device_that_is_not_observed_is_away_and_keeps_its_name() {
        let mut registry = Registry::new(Vec::new(), Vendors::default());
        registry.update(&[host(TV, "lgwebostv", 0)], 100, 2.0, true);
        registry
            .edit(TV, |stored| stored.name = "Living-room TV".into())
            .unwrap();
        assert!(!registry.forget(TV), "an online device is not forgotten");
        registry.update(&[], 200, 2.0, true);
        let device = &list(&registry)[0];
        assert!(!device.online && device.named && device.name == "Living-room TV");
        assert_eq!(device.last_seen, 100);
        assert_eq!(device.kind, "tv");
        assert!(registry.forget(TV));
        assert!(list(&registry).is_empty());
    }

    #[test]
    fn a_device_known_from_before_does_not_start_with_a_burst() {
        let stored = Stored {
            mac: TV.into(),
            ..Stored::default()
        };
        let mut registry = Registry::new(vec![stored], Vendors::default());
        // The counters have been running since long before this start.
        let update = registry.update(&[host(TV, "tv", 9_000_000_000)], 100, 2.0, false);
        assert_eq!(update.used[0].1, Used::default());
        assert_eq!(list(&registry)[0].down, 0.0);
        let update = registry.update(&[host(TV, "tv", 9_000_002_000)], 102, 2.0, false);
        assert_eq!(update.used[0].1.down, 2_000);
    }

    #[test]
    fn names_fall_back_sensibly() {
        let stored = Stored {
            mac: "00:1b:a9:44:07:30".into(),
            ip: "10.10.10.50".into(),
            ..Stored::default()
        };
        let vendors = Vendors::parse("00-1B-A9   (hex)\t\tBrother Industries\n");
        let registry = Registry::new(vec![stored], vendors);
        let device = &list(&registry)[0];
        assert_eq!(device.name, "10.10.10.50");
        assert_eq!(device.kind, "printer");
        assert_eq!(registry.name_of("unknown"), "unknown");
    }

    #[test]
    fn learned_hostnames_replace_fallbacks_but_never_manual_names() {
        let mut registry = Registry::new(Vec::new(), Vendors::default());
        registry.update(&[host(TV, "", 0)], 100, 2.0, true);
        assert_eq!(list(&registry)[0].name, "192.168.1.42");
        registry.update(&[host(TV, "living-room-tv", 0)], 102, 2.0, true);
        assert_eq!(list(&registry)[0].name, "living-room-tv");
        registry.edit(TV, |d| d.name = "My TV".into()).unwrap();
        registry.update(&[host(TV, "new-hostname", 0)], 104, 2.0, true);
        assert_eq!(list(&registry)[0].name, "My TV");
        assert_eq!(list(&registry)[0].hostname, "new-hostname");
    }
}
