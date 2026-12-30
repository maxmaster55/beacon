//! The devices Beacon knows: what it has seen join, what the person named
//! them, and how much each is using.
//!
//! A device is known by the hardware address it was first seen with. A
//! phone with private addresses may later use others; those are matched to
//! it by [`Identity`] and kept in its record, so it stays one device.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use beacon_proto::net::{is_private_mac, Config, Device, DeviceRule, Medium, Used};

use crate::db::Stored;
use crate::observe::Host;
use crate::usage::Counter;

/// How long a device may stay unseen before its record is written, so a
/// restart does not lose much. Its address or name changing writes at once.
const SAVE_EVERY_SECS: u64 = 300;
/// Addresses kept per device. A phone that makes a new one every day would
/// otherwise grow its record, and its firewall rules, without end.
const MAX_ADDRESSES: usize = 8;
/// How long a device with a private address and nothing else to know it by
/// is kept unseen. It cannot be recognised again, so it would only pile up.
const FORGET_UNKNOWABLE_SECS: u64 = 7 * 86_400;

struct Known {
    stored: Stored,
    vendor: String,
    online: bool,
    /// Since when it is online without a break.
    online_since: Option<u64>,
    /// It was said to have joined, or that is no news.
    announced: bool,
    medium: Medium,
    signal: Option<i32>,
    /// The kernel's counters for each address, turned into what each
    /// observation added.
    counters: HashMap<String, (Counter, Counter)>,
    down: f64,
    up: f64,
    saved_at: u64,
}

/// What one observation, or a tidy, changed.
#[derive(Default)]
pub struct Update {
    /// Records to write to the database.
    pub save: Vec<Stored>,
    /// Records folded into another or aged out, to delete from the database.
    pub forget: Vec<String>,
    /// Devices that have an address they did not have before. Their rules
    /// must be put on the system again to cover it.
    pub readdressed: Vec<String>,
    /// What each device used since the last observation, by its `mac`.
    pub used: Vec<(String, Used)>,
}

pub struct Registry {
    known: BTreeMap<String, Known>,
    /// Which device each address belongs to, by its `mac`.
    owners: HashMap<String, String>,
    vendors: Vendors,
    /// Seconds a device must be here before it is said to have joined.
    stay: u64,
}

/// What says two sightings are the same device.
#[derive(Debug, PartialEq, Eq, Hash)]
enum Identity<'a> {
    /// A DHCP client id that does not just repeat the address: it stays
    /// when the address changes.
    ClientId(&'a str),
    /// The name a device with a private address gives. Weaker, but phones
    /// keep it when they make a new address.
    Hostname(String),
    /// Nothing better: the address is the device.
    Address(&'a str),
}

/// The client id, unless it is the usual type 1 plus the address itself,
/// which changes with the address and so tells nothing more.
fn stable_client_id<'a>(mac: &str, client_id: &'a str) -> Option<&'a str> {
    (!client_id.is_empty() && client_id.strip_prefix("01:") != Some(mac)).then_some(client_id)
}

fn identity<'a>(mac: &'a str, client_id: &'a str, hostname: &str) -> Identity<'a> {
    if let Some(id) = stable_client_id(mac, client_id) {
        Identity::ClientId(id)
    } else if is_private_mac(mac) && !hostname.is_empty() {
        Identity::Hostname(hostname.to_ascii_lowercase())
    } else {
        Identity::Address(mac)
    }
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
        if is_private_mac(mac) {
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
            is_new: self.is_new(),
            addresses: stored.addresses.clone(),
            ..Device::default()
        }
    }

    /// Whether it joined and no one has looked at it yet.
    fn is_new(&self) -> bool {
        self.announced && !self.stored.seen
    }

    /// The address in use now, or last.
    fn address(&self) -> &str {
        &self.stored.addresses[0]
    }

    fn identity(&self) -> Identity<'_> {
        identity(self.address(), &self.stored.client_id, &self.stored.hostname)
    }

    fn fresh(stored: Stored, vendor: String) -> Known {
        Known {
            vendor,
            online: false,
            online_since: None,
            announced: true,
            medium: Medium::Unknown,
            signal: None,
            counters: HashMap::new(),
            down: 0.0,
            up: 0.0,
            saved_at: stored.last_seen,
            stored,
        }
    }

    /// Takes `other`, the same device under another record, into this one.
    /// The newer of the two says what is current.
    fn absorb(&mut self, other: Known) {
        let (mine, theirs) = (&mut self.stored, other.stored);
        let newer = theirs.last_seen > mine.last_seen;
        let mut addresses = if newer {
            [theirs.addresses, std::mem::take(&mut mine.addresses)].concat()
        } else {
            [std::mem::take(&mut mine.addresses), theirs.addresses].concat()
        };
        let mut kept = BTreeSet::new();
        addresses.retain(|address| kept.insert(address.clone()));
        mine.addresses = addresses;
        if newer {
            for (field, value) in [(&mut mine.ip, theirs.ip), (&mut mine.hostname, theirs.hostname)] {
                if !value.is_empty() {
                    *field = value;
                }
            }
        }
        if mine.name.is_empty() {
            mine.name = theirs.name;
        }
        if mine.client_id.is_empty() {
            mine.client_id = theirs.client_id;
        }
        mine.first_seen = mine.first_seen.min(theirs.first_seen);
        mine.last_seen = mine.last_seen.max(theirs.last_seen);
        mine.seen |= theirs.seen;
        self.online |= other.online;
        self.online_since = self.online_since.or(other.online_since);
        self.announced |= other.announced;
        self.down += other.down;
        self.up += other.up;
        self.counters.extend(other.counters);
    }

    /// Drops the oldest addresses beyond [`MAX_ADDRESSES`]; returns them.
    fn trim(&mut self) -> Vec<String> {
        let addresses = &mut self.stored.addresses;
        addresses.split_off(addresses.len().min(MAX_ADDRESSES))
    }
}

impl Registry {
    /// `stay` is how many seconds a device must be here before it is said to
    /// have joined.
    pub fn new(stored: Vec<Stored>, vendors: Vendors, stay: u64) -> Registry {
        let mut registry = Registry {
            stay,
            known: BTreeMap::new(),
            owners: HashMap::new(),
            vendors,
        };
        for mut stored in stored {
            // Records from before addresses were kept have only their own.
            if stored.addresses.is_empty() {
                stored.addresses.push(stored.mac.clone());
            }
            let vendor = registry.vendors.of(&stored.addresses[0]);
            // One that was here only for a moment was never said to have joined.
            let stayed = stored.last_seen.saturating_sub(stored.first_seen) >= stay;
            registry.insert(Known {
                announced: stored.seen || stayed,
                ..Known::fresh(stored, vendor)
            });
        }
        registry
    }

    fn insert(&mut self, known: Known) {
        let key = &known.stored.mac;
        self.owners.insert(key.clone(), key.clone());
        for address in &known.stored.addresses {
            self.owners.insert(address.clone(), key.clone());
        }
        self.known.insert(key.clone(), known);
    }

    /// The device `host` is, by its address or else by its identity.
    fn owner_of(&self, host: &Host) -> Option<String> {
        if let Some(key) = self.owners.get(&host.mac) {
            return Some(key.clone());
        }
        let wanted = identity(&host.mac, &host.client_id, &host.hostname);
        if let Identity::Address(_) = wanted {
            return None;
        }
        // Two phones may share a name; one already online now is another device.
        let busy = |known: &Known| matches!(wanted, Identity::Hostname(_)) && known.online;
        self.known
            .iter()
            .find(|(_, known)| known.identity() == wanted && !busy(known))
            .map(|(key, _)| key.clone())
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
        // Each device seen, and whether its record changed.
        let mut touched: BTreeMap<String, bool> = BTreeMap::new();
        // Addresses online now, to tell which one a device is using.
        let mut online = BTreeSet::new();
        for host in hosts {
            let (key, fresh) = match self.owner_of(host) {
                Some(key) => (key, false),
                // A lease outlives a visit. Someone who has not been here
                // since Beacon looks, or who was just forgotten, has not
                // joined.
                None if !host.online && !settling => continue,
                None => {
                    let stored = Stored {
                        mac: host.mac.clone(),
                        addresses: vec![host.mac.clone()],
                        first_seen: now,
                        seen: settling,
                        ..Stored::default()
                    };
                    self.insert(Known {
                        saved_at: 0,
                        announced: settling,
                        ..Known::fresh(stored, String::new())
                    });
                    (host.mac.clone(), true)
                }
            };
            let known = self.known.get_mut(&key).expect("owners only name known devices");
            if known.vendor.is_empty() {
                known.vendor = if host.vendor.is_empty() {
                    self.vendors.of(&host.mac)
                } else {
                    host.vendor.clone()
                };
            }
            let mut changed = fresh;
            if !known.stored.addresses.contains(&host.mac) {
                // A new address is the one it uses now.
                known.stored.addresses.insert(0, host.mac.clone());
                self.owners.insert(host.mac.clone(), key.clone());
                for dropped in known.trim() {
                    if dropped != key {
                        self.owners.remove(&dropped);
                    }
                }
                update.readdressed.push(key.clone());
                changed = true;
            }
            if !host.hostname.is_empty() && host.hostname != known.stored.hostname {
                known.stored.hostname = host.hostname.clone();
                changed = true;
            }
            if let Some(id) = stable_client_id(&host.mac, &host.client_id) {
                if id != known.stored.client_id {
                    known.stored.client_id = id.to_owned();
                    changed = true;
                }
            }
            if !host.ip.is_empty() && host.ip != known.stored.ip && (host.online || !known.online) {
                known.stored.ip = host.ip.clone();
                changed = true;
            }
            if host.medium != Medium::Unknown {
                known.medium = host.medium;
            }
            if host.online {
                known.signal = host.signal;
                known.stored.last_seen = now;
                online.insert(host.mac.clone());
            }
            known.online |= host.online;
            // A direction that could not be read leaves its counter alone.
            let (down_count, up_count) = known.counters.entry(host.mac.clone()).or_default();
            let used = Used {
                down: host.down_total.map_or(0, |total| down_count.take(total)),
                up: host.up_total.map_or(0, |total| up_count.take(total)),
            };
            if dt > 0.0 {
                known.down += used.down as f64 / dt;
                known.up += used.up as f64 / dt;
            }
            update.used.push((key.clone(), used));
            *touched.entry(key).or_default() |= changed;
        }
        for known in self.known.values_mut() {
            known.online_since = known.online.then(|| known.online_since.unwrap_or(now));
        }
        for (key, mut changed) in touched {
            let known = self.known.get_mut(&key).expect("touched devices are known");
            // An address that went quiet gives way to one in use.
            if !online.contains(known.address()) {
                if let Some(at) = known.stored.addresses.iter().position(|a| online.contains(a)) {
                    let address = known.stored.addresses.remove(at);
                    known.stored.addresses.insert(0, address);
                    changed = true;
                }
            }
            if changed || now.saturating_sub(known.saved_at) >= SAVE_EVERY_SECS && known.online {
                known.saved_at = now;
                update.save.push(known.stored.clone());
            }
        }
        update
    }

    /// Folds records that turn out to be one device into one, and forgets
    /// devices with a private address that were away a long time and have
    /// nothing to know them by. `has_rule` tells which records settings
    /// name: those are kept, and two of them are never folded together, as
    /// one set of rules would be lost.
    pub fn tidy(&mut self, now: u64, has_rule: &dyn Fn(&str) -> bool) -> Update {
        let mut update = Update::default();
        let mut groups: Vec<Vec<String>> = Vec::new();
        {
            let mut by_identity: HashMap<Identity<'_>, usize> = HashMap::new();
            for (key, known) in &self.known {
                let id = known.identity();
                if let Identity::Address(_) = id {
                    continue;
                }
                match by_identity.get(&id) {
                    Some(&at) => groups[at].push(key.clone()),
                    None => {
                        by_identity.insert(id, groups.len());
                        groups.push(vec![key.clone()]);
                    }
                }
            }
        }
        for mut group in groups.into_iter().filter(|group| group.len() > 1) {
            let online = group.iter().filter(|key| self.known[*key].online).count();
            if online > 1 || group.iter().filter(|key| has_rule(key)).count() > 1 {
                continue;
            }
            // The one settings name, else the one the person named, else the oldest.
            group.sort_by_key(|key| {
                let stored = &self.known[key].stored;
                (!has_rule(key), stored.name.is_empty(), stored.first_seen)
            });
            let into = group.remove(0);
            for key in group {
                let other = self.known.remove(&key).expect("grouped devices are known");
                self.known.get_mut(&into).expect("grouped devices are known").absorb(other);
                update.forget.push(key);
            }
            let known = self.known.get_mut(&into).expect("grouped devices are known");
            known.trim();
            update.save.push(known.stored.clone());
            let forgotten = &update.forget;
            self.owners.retain(|_, owner| *owner != into && !forgotten.contains(owner));
            let known = self.known.remove(&into).expect("grouped devices are known");
            self.insert(known);
            update.readdressed.push(into);
        }
        let unknowable: Vec<String> = self
            .known
            .iter()
            .filter(|(key, known)| {
                let stored = &known.stored;
                !known.online
                    && stored.addresses.iter().all(|address| is_private_mac(address))
                    && matches!(known.identity(), Identity::Address(_))
                    && stored.name.is_empty()
                    && !has_rule(key)
                    && now.saturating_sub(stored.last_seen) >= FORGET_UNKNOWABLE_SECS
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in unknowable {
            self.remove(&key);
            update.forget.push(key);
        }
        update
    }

    /// Devices never seen before that have been here for long enough, each
    /// told once. A phone that made a new address is known by its name, which
    /// comes a moment after the address: a [`Registry::tidy`] before this
    /// folds its new record away.
    pub fn joined(&mut self, now: u64) -> Vec<String> {
        let mut joined = Vec::new();
        for (key, known) in &mut self.known {
            let here = known.online_since.is_some_and(|since| now.saturating_sub(since) >= self.stay);
            if here && !known.announced {
                known.announced = true;
                // Saved at the next look, so a restart knows that it stayed.
                known.saved_at = 0;
                joined.push(key.clone());
            }
        }
        joined
    }

    fn remove(&mut self, key: &str) {
        self.known.remove(key);
        self.owners.retain(|_, owner| owner != key);
    }

    /// `config` with each device rule repeated for every other address the
    /// device has used, so a phone that changed its address keeps its rules.
    pub fn expand(&self, config: &Config) -> Config {
        let mut expanded = config.clone();
        for rule in &config.devices {
            let Some(known) = self.known.get(&rule.mac) else { continue };
            for address in known.stored.addresses.iter().filter(|address| **address != rule.mac) {
                expanded.devices.push(DeviceRule {
                    mac: address.clone(),
                    ..rule.clone()
                });
            }
        }
        expanded
    }

    /// `keys` and every address the devices they name have used.
    pub fn spread(&self, keys: Vec<String>) -> Vec<String> {
        let mut all = BTreeSet::new();
        for key in keys {
            if let Some(known) = self.known.get(&key) {
                all.extend(known.stored.addresses.iter().cloned());
            }
            all.insert(key);
        }
        all.into_iter().collect()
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
                self.remove(mac);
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
        let mut registry = Registry::new(Vec::new(), Vendors::default(), 20);
        let update = registry.update(&[host(TV, "lgwebostv", 0)], 100, 2.0, true);
        assert!(registry.joined(100).is_empty());
        assert_eq!(update.save.len(), 1);
        assert!(!list(&registry)[0].is_new);

        let chip = "24:6f:28:3f:a2:c8";
        let both = [host(TV, "lgwebostv", 0), host(chip, "espressif-3fa2", 0)];
        let fresh = |registry: &Registry| {
            let device = list(registry).into_iter().find(|d| d.mac == chip).unwrap();
            assert!(device.kind == "chip" && device.first_seen == 200);
            device.is_new
        };
        // It is listed at once, and news once it has stayed for a while.
        registry.update(&both, 200, 2.0, false);
        assert!(registry.joined(200).is_empty() && !fresh(&registry));
        // A break starts the wait over.
        registry.update(&both[..1], 210, 2.0, false);
        registry.update(&both, 212, 2.0, false);
        registry.update(&both, 231, 2.0, false);
        assert!(registry.joined(231).is_empty() && !fresh(&registry));
        registry.update(&both, 232, 2.0, false);
        assert_eq!(registry.joined(232), [chip]);
        assert!(fresh(&registry));
        // Told once.
        registry.update(&both, 234, 2.0, false);
        assert!(registry.joined(234).is_empty() && fresh(&registry));
    }

    #[test]
    fn a_restart_tells_a_short_visit_from_a_device_that_joined() {
        let chip = "24:6f:28:3f:a2:c8";
        let restarted = |looks: &[u64]| {
            let mut registry = Registry::new(Vec::new(), Vendors::default(), 20);
            registry.update(&[], 10, 2.0, true);
            let mut saved = None;
            for now in looks {
                saved = registry.update(&[host(chip, "visitor", 0)], *now, 2.0, false).save.pop().or(saved);
                registry.joined(*now);
            }
            let mut registry = Registry::new(saved.into_iter().collect(), Vendors::default(), 20);
            let was_new = list(&registry)[0].is_new;
            registry.update(&[host(chip, "visitor", 0)], 9000, 2.0, false);
            (was_new, registry.joined(9000 + 20).len())
        };
        assert_eq!(restarted(&[1000, 1002]), (false, 1));
        assert_eq!(restarted(&[1000, 1020, 1022]), (true, 0));
    }

    #[test]
    fn a_phone_whose_name_comes_late_does_not_join_again() {
        let mut registry = Registry::new(Vec::new(), Vendors::default(), 20);
        registry.update(&[host(PHONE_A, "pixel-7", 0)], 100, 2.0, true);
        registry.update(&[], 200, 2.0, false);
        for round in 0..5 {
            let (mac, at) = (format!("da:a1:19:00:01:0{round}"), 1000 * (round + 1));
            // Its lease, and with it its name, is there one look later.
            for (now, name) in [(at, ""), (at + 2, "pixel-7"), (at + 60, "pixel-7")] {
                registry.update(&[host(&mac, name, 0)], now, 2.0, false);
                registry.tidy(now, &|_| false);
                assert!(registry.joined(now).is_empty(), "round {round} at {now}");
            }
            registry.update(&[], at + 100, 2.0, false);
            assert_eq!(keys(&registry), [PHONE_A]);
            assert!(!list(&registry)[0].is_new);
        }
    }

    #[test]
    fn totals_become_rates_and_what_each_used() {
        let mut registry = Registry::new(Vec::new(), Vendors::default(), 20);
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
        let mut registry = Registry::new(Vec::new(), Vendors::default(), 20);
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
        let mut registry = Registry::new(vec![stored], Vendors::default(), 20);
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
        let registry = Registry::new(vec![stored], vendors, 20);
        let device = &list(&registry)[0];
        assert_eq!(device.name, "10.10.10.50");
        assert_eq!(device.kind, "printer");
        assert_eq!(registry.name_of("unknown"), "unknown");
    }

    #[test]
    fn learned_hostnames_replace_fallbacks_but_never_manual_names() {
        let mut registry = Registry::new(Vec::new(), Vendors::default(), 20);
        registry.update(&[host(TV, "", 0)], 100, 2.0, true);
        assert_eq!(list(&registry)[0].name, "192.168.1.42");
        registry.update(&[host(TV, "living-room-tv", 0)], 102, 2.0, true);
        assert_eq!(list(&registry)[0].name, "living-room-tv");
        registry.edit(TV, |d| d.name = "My TV".into()).unwrap();
        registry.update(&[host(TV, "new-hostname", 0)], 104, 2.0, true);
        assert_eq!(list(&registry)[0].name, "My TV");
        assert_eq!(list(&registry)[0].hostname, "new-hostname");
    }

    /// Private addresses: the locally administered bit is set.
    const PHONE_A: &str = "da:a1:19:00:00:01";
    const PHONE_B: &str = "da:a1:19:00:00:02";

    fn with_client_id(mac: &str, name: &str, client_id: &str) -> Host {
        Host {
            client_id: client_id.into(),
            ..host(mac, name, 0)
        }
    }

    fn keys(registry: &Registry) -> Vec<String> {
        list(registry).into_iter().map(|device| device.mac).collect()
    }

    #[test]
    fn a_new_address_with_the_same_client_id_is_the_same_device() {
        let mut registry = Registry::new(Vec::new(), Vendors::default(), 20);
        let (first, second) = ("00:11:22:33:44:01", "00:11:22:33:44:02");
        registry.update(&[with_client_id(first, "", "ff:00:00:12:34")], 100, 2.0, true);
        let update = registry.update(&[with_client_id(second, "", "ff:00:00:12:34")], 200, 2.0, true);
        assert_eq!(keys(&registry), [first]);
        assert_eq!(update.readdressed, [first]);
        assert_eq!(list(&registry)[0].addresses, [second, first]);
        // A client id that only repeats the address says nothing more.
        let (third, fourth) = ("00:11:22:33:44:03", "00:11:22:33:44:04");
        registry.update(&[with_client_id(third, "", &format!("01:{third}"))], 300, 2.0, true);
        registry.update(&[with_client_id(fourth, "", &format!("01:{fourth}"))], 400, 2.0, true);
        assert_eq!(keys(&registry).len(), 3);
    }

    #[test]
    fn a_private_address_with_the_same_name_is_the_same_device() {
        let mut registry = Registry::new(Vec::new(), Vendors::default(), 20);
        registry.update(&[host(PHONE_A, "Pixel-7", 0)], 100, 2.0, true);
        // Names are matched without regard to case.
        let update = registry.update(&[host(PHONE_B, "pixel-7", 0)], 200, 2.0, true);
        assert_eq!(keys(&registry), [PHONE_A]);
        assert_eq!(update.readdressed, [PHONE_A]);
        let device = &list(&registry)[0];
        assert_eq!(device.addresses, [PHONE_B, PHONE_A]);
        assert!(device.online);
    }

    #[test]
    fn two_factory_addresses_with_one_name_stay_two_devices() {
        let mut registry = Registry::new(Vec::new(), Vendors::default(), 20);
        registry.update(&[host("00:11:22:33:44:55", "android", 0)], 100, 2.0, true);
        let update = registry.update(&[host("00:11:22:33:44:66", "android", 0)], 200, 2.0, true);
        assert_eq!(keys(&registry).len(), 2);
        assert!(update.readdressed.is_empty());
    }

    #[test]
    fn a_name_already_online_is_another_device() {
        let mut registry = Registry::new(Vec::new(), Vendors::default(), 20);
        registry.update(&[host(PHONE_A, "iphone", 0), host(PHONE_B, "iphone", 0)], 100, 2.0, true);
        assert_eq!(keys(&registry).len(), 2);
        // And a tidy does not fold them while both are online.
        let tidied = registry.tidy(100, &|_| false);
        assert!(tidied.forget.is_empty());
        assert_eq!(keys(&registry).len(), 2);
    }

    #[test]
    fn rules_and_holds_follow_the_device_to_its_new_address() {
        let mut registry = Registry::new(Vec::new(), Vendors::default(), 20);
        registry.update(&[host(PHONE_A, "pixel-7", 0)], 100, 2.0, true);
        registry.update(&[host(PHONE_B, "pixel-7", 0)], 200, 2.0, true);
        let mut config = Config::default();
        config.rule_mut(PHONE_A).blocked = true;
        config.rule_mut(TV).limit_mbit = 5;
        let expanded = registry.expand(&config);
        let copy = expanded.rule_for(PHONE_B).expect("the new address has the rules");
        assert!(copy.blocked);
        // Settings themselves still name only the first address.
        assert!(config.rule_for(PHONE_B).is_none());
        assert_eq!(expanded.devices.len(), 3);
        assert_eq!(
            registry.spread(vec![PHONE_A.into(), TV.into()]),
            [TV, PHONE_A, PHONE_B]
        );
    }

    #[test]
    fn a_tidy_folds_saved_records_of_one_device() {
        let stored = |mac: &str, first_seen: u64, last_seen: u64, name: &str| Stored {
            mac: mac.into(),
            addresses: vec![mac.into()],
            hostname: "pixel-7".into(),
            name: name.into(),
            first_seen,
            last_seen,
            ..Stored::default()
        };
        let older = stored(PHONE_A, 10, 50, "");
        let newer = stored(PHONE_B, 20, 90, "Sam's phone");
        let mut registry = Registry::new(vec![older, newer], Vendors::default(), 20);
        let tidied = registry.tidy(100, &|_| false);
        // The one the person named stays; the newer address comes first.
        assert_eq!(tidied.forget, [PHONE_A]);
        assert_eq!(keys(&registry), [PHONE_B]);
        let device = &list(&registry)[0];
        assert_eq!(device.addresses, [PHONE_B, PHONE_A]);
        assert_eq!((device.first_seen, device.name.as_str()), (10, "Sam's phone"));
        assert_eq!(tidied.save.len(), 1);
        // Two records with rules of their own are left apart.
        let mut registry = Registry::new(
            vec![stored(PHONE_A, 10, 50, ""), stored(PHONE_B, 20, 90, "")],
            Vendors::default(),
            20,
        );
        assert!(registry.tidy(100, &|_| true).forget.is_empty());
    }

    #[test]
    fn a_tidy_ages_out_private_devices_it_could_never_recognise() {
        let day = 86_400;
        let away = |mac: &str, name: &str| Stored {
            mac: mac.into(),
            addresses: vec![mac.into()],
            name: name.into(),
            last_seen: day,
            ..Stored::default()
        };
        let named = "da:a1:19:00:00:03";
        let ruled = "da:a1:19:00:00:04";
        let factory = "00:11:22:33:44:55";
        let stored = vec![
            away(PHONE_A, ""),
            away(named, "Guest"),
            away(ruled, ""),
            away(factory, ""),
        ];
        let mut registry = Registry::new(stored, Vendors::default(), 20);
        // Not yet a week.
        assert!(registry.tidy(7 * day, &|key| key == ruled).forget.is_empty());
        let tidied = registry.tidy(8 * day, &|key| key == ruled);
        assert_eq!(tidied.forget, [PHONE_A]);
        let mut left = keys(&registry);
        left.sort();
        assert_eq!(left, [factory, named, ruled]);
    }

    #[test]
    fn a_forgotten_device_does_not_join_again_from_its_lease() {
        let mut registry = Registry::new(Vec::new(), Vendors::default(), 0);
        registry.update(&[host(TV, "tv", 0)], 100, 2.0, true);
        let mut away = host(TV, "tv", 0);
        away.online = false;
        registry.update(&[away.clone()], 200, 2.0, false);
        assert!(registry.forget(TV));
        let update = registry.update(&[away], 202, 2.0, false);
        assert!(update.save.is_empty() && registry.known.is_empty());
        registry.update(&[host(TV, "tv", 0)], 300, 2.0, false);
        assert_eq!(registry.joined(300), [TV]);
    }
}
