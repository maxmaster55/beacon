//! What the network is doing, read from the kernel and the programs Beacon
//! runs. The parsers are pure; `Real::observe` in `system` feeds them.

use std::collections::{BTreeMap, HashMap};

use beacon_proto::net::{Link, Medium};
use serde_json::Value;

/// One device as the system sees it right now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Host {
    pub mac: String,
    pub ip: String,
    pub hostname: String,
    /// What the device calls itself to the DHCP server (option 61), or "".
    pub client_id: String,
    /// Known only in demo mode; otherwise looked up from the hardware address.
    pub vendor: String,
    pub medium: Medium,
    pub signal: Option<i32>,
    pub online: bool,
    /// Bytes from and to the internet since its counter began. `None` when
    /// that count could not be read this time, which is not the same as 0:
    /// a 0 would make the next reading look like all new.
    pub down_total: Option<u64>,
    pub up_total: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PeerSeen {
    pub public_key: String,
    pub endpoint: String,
    pub last_seen: u64,
    pub rx: u64,
    pub tx: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Observed {
    pub links: Vec<Link>,
    pub hosts: Vec<Host>,
    /// Bytes from and to the internet: Beacon's line counters while its
    /// rules are loaded, else the internet port's own since boot.
    pub wan_rx: u64,
    pub wan_tx: u64,
    /// True when `wan_rx` and `wan_tx` come from Beacon's line counters.
    pub line_counted: bool,
    /// True when `wan_rx` is what fair sharing's download queue was given,
    /// which is more than the rules see: they come after it.
    pub line_queued: bool,
    /// True when each device's downloads could be read.
    pub metered: bool,
    pub connections: u64,
    /// Packets from the internet dropped since the rules were loaded.
    pub dropped: u64,
    pub peers: Vec<PeerSeen>,
}

/// A queue, or a hook for filters, on one of the ports.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Queue {
    pub dev: String,
    pub kind: String,
    pub handle: String,
    /// It has the port to itself, rather than being part of another queue.
    pub root: bool,
    /// The number of the list of filters it uses, or 0 when that is its own.
    pub block: u64,
}

/// `tc qdisc show`. Not its JSON: one queue of a kind that `tc` cannot put
/// in JSON, on any port, spoils that for all of them.
pub fn parse_queues(text: &str) -> Vec<Queue> {
    let queue = |line: &str| {
        let words: Vec<&str> = line.strip_prefix("qdisc ")?.split_whitespace().collect();
        let after = |key: &str| {
            let at = words.iter().position(|word| *word == key)?;
            words.get(at + 1).copied()
        };
        Some(Queue {
            dev: after("dev")?.to_owned(),
            kind: words.first()?.to_string(),
            handle: words.get(1)?.to_string(),
            root: words.contains(&"root"),
            block: after("ingress_block")
                .and_then(|block| block.parse().ok())
                .unwrap_or(0),
        })
    };
    text.lines().filter_map(queue).collect()
}

/// `tc -s -j filter show block`: the bytes its filters have sent on to
/// another device.
pub fn parse_redirected(json: &str) -> Option<u64> {
    let filters: Vec<Value> = serde_json::from_str(json).ok()?;
    let actions = filters
        .iter()
        .filter_map(|filter| filter["options"]["actions"].as_array());
    actions
        .flatten()
        .filter(|action| action["kind"] == "mirred")
        .filter_map(|action| action["stats"]["bytes"].as_u64())
        .reduce(|all, bytes| all + bytes)
}

/// `ip -j addr`: every interface except loopback, with its first IPv4 address.
pub fn parse_links(json: &str) -> Vec<Link> {
    let Ok(Value::Array(items)) = serde_json::from_str(json) else {
        return Vec::new();
    };
    items
        .iter()
        .filter(|item| item["link_type"] != "loopback")
        .filter_map(|item| {
            let flags = item["flags"].as_array()?;
            let has = |flag: &str| flags.iter().any(|f| f == flag);
            let address = item["addr_info"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|a| a["family"] == "inet" && a["scope"] == "global")
                .map(|a| format!("{}/{}", a["local"].as_str().unwrap_or(""), a["prefixlen"]))
                .unwrap_or_default();
            Some(Link {
                name: item["ifname"].as_str()?.to_owned(),
                up: has("LOWER_UP"),
                mac: item["address"].as_str().unwrap_or("").to_owned(),
                address,
                ..Link::default()
            })
        })
        .collect()
}

/// One neighbour-table entry.
#[derive(Debug, PartialEq)]
pub struct Neighbour {
    pub ip: String,
    pub dev: String,
    pub mac: String,
    /// The kernel has heard from it, or has not yet given up on it.
    pub present: bool,
}

/// `ip -j -4 neigh`.
pub fn parse_neigh(json: &str) -> Vec<Neighbour> {
    let Ok(Value::Array(items)) = serde_json::from_str(json) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let states = item["state"].as_array()?;
            let present = states
                .iter()
                .any(|s| matches!(s.as_str(), Some("REACHABLE" | "STALE" | "DELAY" | "PROBE")));
            Some(Neighbour {
                ip: item["dst"].as_str()?.to_owned(),
                dev: item["dev"].as_str()?.to_owned(),
                mac: item["lladdr"].as_str()?.to_ascii_lowercase(),
                present,
            })
        })
        .collect()
}

/// One line of dnsmasq's lease file. Name and client id are "" when the
/// device gave none.
#[derive(Debug, PartialEq)]
pub struct Lease {
    pub mac: String,
    pub ip: String,
    pub name: String,
    pub client_id: String,
}

/// dnsmasq's lease file: `expiry mac ip hostname client-id` per line.
pub fn parse_leases(text: &str) -> Vec<Lease> {
    let given = |field: Option<&str>| field.filter(|f| *f != "*").unwrap_or("").to_owned();
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let _expiry = fields.next()?;
            let mac = fields.next()?.to_ascii_lowercase();
            let ip = fields.next()?.to_owned();
            let name = given(fields.next());
            let client_id = given(fields.next()).to_ascii_lowercase();
            // IPv6 leases carry an IAID where the hardware address would be.
            (mac.len() == 17 && ip.contains('.')).then_some(Lease { mac, ip, name, client_id })
        })
        .collect()
}

/// The entry that says where each device is now, out of the kernel's list
/// (`neighbours`, on the home side). A device that changed its address has
/// an entry for each for a while: one that is present counts before one that
/// is not, then the leased one, or else always the same one.
pub fn current<'a>(neighbours: &[&'a Neighbour], leases: &[Lease]) -> Vec<&'a Neighbour> {
    let mut best: BTreeMap<&str, (_, &Neighbour)> = BTreeMap::new();
    for &n in neighbours {
        let leased = leases.iter().any(|l| l.mac == n.mac && l.ip == n.ip);
        let rank = (!n.present, !leased, n.ip.parse::<std::net::Ipv4Addr>().ok());
        match best.get(n.mac.as_str()) {
            Some((other, _)) if *other <= rank => {}
            _ => {
                best.insert(&n.mac, (rank, n));
            }
        }
    }
    best.into_values().map(|(_, n)| n).collect()
}

/// `iw dev <card> station dump`: hardware address and signal in dBm.
pub fn parse_stations(text: &str) -> Vec<(String, Option<i32>)> {
    let mut stations: Vec<(String, Option<i32>)> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Station ") {
            if let Some(mac) = rest.split_whitespace().next() {
                stations.push((mac.to_ascii_lowercase(), None));
            }
        } else if let Some(rest) = line.strip_prefix("signal:") {
            let dbm = rest.split_whitespace().next().and_then(|v| v.parse().ok());
            if let Some(last) = stations.last_mut() {
                last.1 = dbm;
            }
        }
    }
    stations
}

/// `nft -j list set`: bytes counted per element, here a hardware address.
/// `None` unless the output holds the set.
pub fn parse_acct(json: &str) -> Option<HashMap<String, u64>> {
    let root = serde_json::from_str::<Value>(json).ok()?;
    let items = root["nftables"].as_array()?;
    let set = items.iter().find(|item| item["set"].is_object())?;
    let mut totals = HashMap::new();
    for elem in set["set"]["elem"].as_array().into_iter().flatten() {
        let elem = &elem["elem"];
        if let (Some(ip), Some(bytes)) = (elem["val"].as_str(), elem["counter"]["bytes"].as_u64()) {
            totals.insert(ip.to_owned(), bytes);
        }
    }
    Some(totals)
}

/// `nft -j list counters table ...`: packets and bytes, by counter name.
pub fn parse_counters(json: &str) -> HashMap<String, (u64, u64)> {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return HashMap::new();
    };
    root["nftables"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let counter = &item["counter"];
            Some((
                counter["name"].as_str()?.to_owned(),
                (counter["packets"].as_u64()?, counter["bytes"].as_u64()?),
            ))
        })
        .collect()
}

/// `wg show <iface> dump`: the first line is the interface, the rest peers.
pub fn parse_wg(text: &str) -> Vec<PeerSeen> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            (fields.len() >= 7).then(|| PeerSeen {
                public_key: fields[0].to_owned(),
                endpoint: if fields[2] == "(none)" {
                    String::new()
                } else {
                    // Drop the port: `203.0.113.9:51234` or `[2001:db8::1]:51234`.
                    fields[2]
                        .rsplit_once(':')
                        .map_or(fields[2], |(host, _)| host)
                        .trim_matches(['[', ']'])
                        .to_owned()
                },
                last_seen: fields[4].parse().unwrap_or(0),
                rx: fields[5].parse().unwrap_or(0),
                tx: fields[6].parse().unwrap_or(0),
            })
        })
        .collect()
}

/// The round-trip time in a `ping` reply line, in milliseconds.
pub fn parse_ping(text: &str) -> Option<f32> {
    let after = text.split("time=").nth(1)?;
    after.split_whitespace().next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_come_from_ip_addr() {
        // Trimmed from a real `ip -j addr`.
        let json = r#"[{"ifindex":1,"ifname":"lo","flags":["LOOPBACK","UP","LOWER_UP"],"link_type":"loopback","address":"00:00:00:00:00:00","addr_info":[{"family":"inet","local":"127.0.0.1","prefixlen":8,"scope":"host"}]},
        {"ifindex":2,"ifname":"enp7s0","flags":["NO-CARRIER","BROADCAST","MULTICAST","UP"],"operstate":"DOWN","link_type":"ether","address":"00:2b:67:ee:de:bd","addr_info":[]},
        {"ifindex":3,"ifname":"wlp0s20f3","flags":["BROADCAST","MULTICAST","UP","LOWER_UP"],"operstate":"UP","link_type":"ether","address":"ac:12:03:8b:ab:23","addr_info":[{"family":"inet","local":"169.254.77.2","prefixlen":16,"scope":"link"},{"family":"inet","local":"192.168.0.133","prefixlen":24,"scope":"global"},{"family":"inet6","local":"fe80::1","prefixlen":64,"scope":"link"}]}]"#;
        let links = parse_links(json);
        assert_eq!(links.len(), 2);
        assert_eq!(
            (
                links[0].name.as_str(),
                links[0].up,
                links[0].address.as_str()
            ),
            ("enp7s0", false, "")
        );
        assert_eq!(links[1].address, "192.168.0.133/24");
        assert!(links[1].up && links[1].mac == "ac:12:03:8b:ab:23");
        assert!(parse_links("not json").is_empty());
    }

    #[test]
    fn neighbours_that_failed_are_absent() {
        let json = r#"[{"dst":"192.168.7.2","dev":"br-lan","lladdr":"76:36:00:04:7B:79","state":["STALE"]},
        {"dst":"192.168.0.1","dev":"br-lan","lladdr":"d8:07:b6:91:a6:66","state":["REACHABLE"]},
        {"dst":"192.168.0.9","dev":"br-lan","state":["FAILED"]}]"#;
        let found = parse_neigh(json);
        // The failed entry has no hardware address and is skipped.
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].mac, "76:36:00:04:7b:79");
        assert!(found[0].present && found[1].present);
    }

    #[test]
    fn leases_keep_names_when_given() {
        let text = "1731662800 a8:23:fe:91:0c:5e 192.168.1.42 lgwebostv 01:a8:23:fe:91:0c:5e\n\
                    1731662801 AA:BB:CC:00:11:22 192.168.1.61 * *\n\
                    duid 00:01:00:01:2c\n\
                    1731662802 123456 fd00::5 phone 00:01\n";
        assert_eq!(
            parse_leases(text),
            [
                Lease {
                    mac: "a8:23:fe:91:0c:5e".into(),
                    ip: "192.168.1.42".into(),
                    name: "lgwebostv".into(),
                    client_id: "01:a8:23:fe:91:0c:5e".into(),
                },
                Lease {
                    mac: "aa:bb:cc:00:11:22".into(),
                    ip: "192.168.1.61".into(),
                    name: String::new(),
                    client_id: String::new(),
                },
            ]
        );
    }

    #[test]
    fn stations_and_their_signal() {
        let text = "Station a8:23:fe:91:0c:5e (on wlan0)\n\tinactive time:\t120 ms\n\tsignal:  \t-52 [-52, -60] dBm\n\ttx bitrate:\t866.7 MBit/s\nStation aa:bb:cc:00:11:22 (on wlan0)\n\trx bytes:\t10\n";
        assert_eq!(
            parse_stations(text),
            [
                ("a8:23:fe:91:0c:5e".to_owned(), Some(-52)),
                ("aa:bb:cc:00:11:22".to_owned(), None)
            ]
        );
    }

    #[test]
    fn wireguard_dump() {
        let text = "privkey\tpubkey\t51820\toff\nPEERKEY=\t(none)\t203.0.113.9:51234\t10.8.0.2/32\t1731662800\t1000\t2000\t25\nOTHER=\t(none)\t(none)\t10.8.0.3/32\t0\t0\t0\toff\n";
        let peers = parse_wg(text);
        assert_eq!(peers.len(), 2);
        assert_eq!(peers[0].endpoint, "203.0.113.9");
        assert_eq!(
            (peers[0].last_seen, peers[0].rx, peers[0].tx),
            (1731662800, 1000, 2000)
        );
        assert_eq!(peers[1].endpoint, "");
    }

    #[test]
    fn redirected_bytes_come_from_the_redirect_alone() {
        // `tc -s -j filter show block 3050`, iproute2 6.19, shortened.
        let json = r#"[{"protocol":"ip","pref":1,"kind":"flower","chain":0},
            {"protocol":"ip","pref":1,"kind":"flower","chain":0,"options":{"handle":1,"actions":[{"order":1,"kind":"gact","control_action":{"type":"pass"},"stats":{"bytes":555,"packets":5,"drops":0}}]}},
            {"protocol":"ip","pref":4,"kind":"flower","chain":0,"options":{"handle":1,"actions":[{"order":1,"kind":"mirred","mirred_action":"redirect","to_dev":"beacon-down","stats":{"bytes":30400,"packets":21,"drops":0}}]}}]"#;
        assert_eq!(parse_redirected(json), Some(30400));
        assert_eq!(parse_redirected("Cannot find block"), None);
        assert_eq!(parse_redirected("[]"), None);
    }

    #[test]
    fn counters_by_hardware_address_and_by_name() {
        // From nft 1.0.9, for a set that forgets idle elements.
        let json = r#"{"nftables": [{"metainfo": {"version": "1.0.9", "release_name": "Old Doc Yak #3", "json_schema_version": 1}}, {"set": {"family": "bridge", "name": "acct_down", "table": "beacon_meter", "type": "ether_addr", "handle": 3, "size": 4096, "flags": ["timeout", "dynamic"], "timeout": 86400, "elem": [{"elem": {"val": "02:00:00:00:00:10", "expires": 86399, "counter": {"packets": 891, "bytes": 1807444}}}]}}]}"#;
        assert_eq!(
            parse_acct(json),
            Some(HashMap::from([("02:00:00:00:00:10".to_owned(), 1807444)]))
        );
        // An empty set is a reading of nothing; no set is no reading.
        let empty = r#"{"nftables": [{"metainfo": {}}, {"set": {"family": "inet", "name": "acct_up", "table": "beacon"}}]}"#;
        assert_eq!(parse_acct(empty), Some(HashMap::new()));
        assert_eq!(parse_acct(r#"{"nftables": [{"metainfo": {}}]}"#), None);
        assert_eq!(parse_acct("not json"), None);
        let json = r#"{"nftables": [{"metainfo": {"version": "1.0.9", "release_name": "Old Doc Yak #3", "json_schema_version": 1}}, {"counter": {"family": "inet", "name": "wan_dropped", "table": "beacon", "handle": 2, "packets": 0, "bytes": 0}}, {"counter": {"family": "inet", "name": "line_down", "table": "beacon", "handle": 3, "packets": 897, "bytes": 1807856}}, {"counter": {"family": "inet", "name": "line_up", "table": "beacon", "handle": 4, "packets": 2, "bytes": 168}}]}"#;
        let counters = parse_counters(json);
        assert_eq!(counters.len(), 3);
        assert_eq!(counters["line_down"], (897, 1807856));
        assert_eq!(counters["wan_dropped"], (0, 0));
        assert!(parse_counters("not json").is_empty());
    }

    #[test]
    fn ping_time() {
        let text = "64 bytes from 1.1.1.1: icmp_seq=1 ttl=57 time=12.4 ms\n";
        assert_eq!(parse_ping(text), Some(12.4));
        assert_eq!(parse_ping("100% packet loss"), None);
    }

    #[test]
    fn a_device_is_where_it_is_now_whatever_addresses_it_had() {
        let near = |ip: &str, present| Neighbour {
            mac: "a".into(),
            ip: ip.into(),
            dev: "br-lan".into(),
            present,
        };
        let lease = |ip: &str| {
            vec![Lease {
                mac: "a".into(),
                ip: ip.into(),
                name: String::new(),
                client_id: String::new(),
            }]
        };
        let seen = |entries: [Neighbour; 2], leases: &[Lease]| {
            let found = current(&entries.iter().collect::<Vec<_>>(), leases);
            assert_eq!(found.len(), 1);
            (found[0].ip.clone(), found[0].present)
        };
        let is = |ip: &str| (ip.to_owned(), true);
        // The address it left does not make it away, in either order.
        assert_eq!(seen([near("10.0.0.9", false), near("10.0.0.100", true)], &[]), is("10.0.0.100"));
        assert_eq!(seen([near("10.0.0.100", true), near("10.0.0.9", false)], &[]), is("10.0.0.100"));
        // The leased one wins, or else always the same one.
        let both = || [near("10.0.0.100", true), near("10.0.0.9", true)];
        assert_eq!(seen(both(), &lease("10.0.0.100")), is("10.0.0.100"));
        assert_eq!(seen(both(), &[]), is("10.0.0.9"));
        // A lease it does not use says nothing.
        let used = [near("10.0.0.9", true), near("10.0.0.100", false)];
        assert_eq!(seen(used, &lease("10.0.0.100")), is("10.0.0.9"));
    }
}
