//! Turns a configuration into the files and commands that make a Linux box
//! a router: an nftables table, systemd-networkd units, and settings for
//! dnsmasq, hostapd and pppd.
//!
//! Nothing here touches the system. Every value has passed `validate::check`,
//! which is what makes plain interpolation safe.

use std::fmt::Write as _;
use std::path::Path;

use beacon_proto::net::{
    Action, Band, Config, DeviceRole, Fallback, Held, Proto, Rule, TunnelUse, WanMode,
    WifiSecurity, Zone, GUEST_BRIDGE, LAN_BRIDGE, TUNNEL_IFACE, VPN_IFACE,
};

use crate::{disguise, tunnel};
use crate::validate::{guest_net, lan_net, protos, Net};

pub const TABLE: &str = "beacon";
/// The bridge table that counts each device's downloads and holds them to
/// its limits. It is loaded on its own, after the main table, so that a
/// kernel refusing it costs the count and the download limits, and never
/// the firewall.
pub const METER_TABLE: &str = "beacon_meter";
/// The bit of a packet's mark that says it was forwarded from the internet,
/// so the meter limits that and nothing else. It is ORed in, never set
/// over the rest of the mark, and sits outside the bits Tailscale (mask
/// 0xff0000) and Kubernetes (0x4000, 0x8000) use. It is set after routing,
/// so no routing rule ever sees it.
const FROM_INTERNET: &str = "0x01000000";
/// The second access point's interface, for guests.
pub const GUEST_AP: &str = "wl-guest";
pub const PPP_IFACE: &str = "ppp0";
/// What Beacon puts on the modem's port for fair sharing in a shared subnet,
/// by the marks that tell it from anyone else's: the device downloads queue
/// on, the handle of its queues, and the number of its list of filters.
pub const DOWN_IFACE: &str = "beacon-down";
pub const QUEUE_HANDLE: &str = "bea:";
pub const FILTER_BLOCK: u64 = 3050;
const HEADER: &str =
    "# Written by Beacon. Edits here are overwritten; change settings in Beacon instead.\n";

/// Everything one configuration turns into.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rendered {
    pub nftables: String,
    /// The per-device download meter, `table bridge beacon_meter`.
    pub meter: String,
    /// Rules that let home traffic past Docker's own forwarding policy.
    /// Loaded only on machines where Docker's chain exists.
    pub docker: String,
    /// File name and contents, for `/run/systemd/network`.
    pub networkd: Vec<(String, String)>,
    pub dnsmasq: String,
    pub hostapd: Option<String>,
    /// pppd's options file, when the provider wants PPPoE.
    pub pppd: Option<String>,
    /// sing-box's settings, when a remote server is used.
    pub tunnel: Option<String>,
    /// `tc` argument lists, run in order. Failures of `del` are expected.
    pub tc: Vec<Vec<String>>,
}

/// Whether there is anything to run: without an internet port and at least
/// one home port or Wi-Fi, the box is not a router yet.
pub fn active(config: &Config) -> bool {
    !config.wan.iface.is_empty() && (!config.lan.ifaces.is_empty() || config.wifi.enabled)
}

/// The interface internet traffic leaves through.
pub fn wan_dev(config: &Config) -> &str {
    match config.wan.mode {
        WanMode::Pppoe => PPP_IFACE,
        WanMode::Shared => LAN_BRIDGE,
        _ => &config.wan.iface,
    }
}

pub fn guest_on(config: &Config) -> bool {
    config.wifi.enabled && config.wifi.guest.enabled
}

/// The bridges home devices are on.
fn home_bridges(config: &Config) -> String {
    let mut bridges = format!("\"{LAN_BRIDGE}\"");
    if guest_on(config) {
        write!(bridges, ", \"{GUEST_BRIDGE}\"").unwrap();
    }
    bridges
}

/// The ports whose devices use this router as their own: the home's, the
/// guests' and the VPN's.
fn home_devs(config: &Config) -> String {
    let mut devs = home_bridges(config);
    if config.vpn.enabled {
        write!(devs, ", \"{VPN_IFACE}\"").unwrap();
    }
    devs
}

/// Matches what the router sends to the internet. In a shared subnet the
/// internet is reached through the home bridge, so the home network's own
/// addresses are what tell the two apart.
fn outward(config: &Config) -> String {
    let wan = wan_dev(config);
    match config.wan.mode {
        WanMode::Shared => format!("oifname \"{wan}\" ip daddr != {}", lan_net(config).cidr()),
        _ => format!("oifname \"{wan}\""),
    }
}

/// Every way out to the internet, the one to the remote server included. A
/// rule about the internet is written once for each.
fn ways_out(config: &Config) -> Vec<String> {
    let mut ways = vec![outward(config)];
    if config.tunnel.enabled {
        ways.push(format!("oifname \"{TUNNEL_IFACE}\""));
    }
    ways
}

/// Matches what reaches the router from the internet; see [`outward`].
fn inward(config: &Config) -> String {
    let wan = wan_dev(config);
    match config.wan.mode {
        WanMode::Shared => format!("iifname \"{wan}\" ip saddr != {}", lan_net(config).cidr()),
        _ => format!("iifname \"{wan}\""),
    }
}

/// Every way in from the internet; see [`ways_out`].
fn ways_in(config: &Config) -> Vec<String> {
    let mut ways = vec![inward(config)];
    if config.tunnel.enabled {
        ways.push(format!("iifname \"{TUNNEL_IFACE}\""));
    }
    ways
}

/// The ways out to the internet, as nftables writes them: the provider's
/// port and, when it is used, the one to the remote server. What is said
/// about the internet is meant for both.
fn internet_devs(config: &Config) -> String {
    let wan = wan_dev(config);
    if config.tunnel.enabled {
        format!("{{ \"{wan}\", \"{TUNNEL_IFACE}\" }}")
    } else {
        format!("\"{wan}\"")
    }
}

fn zone_dev(config: &Config, zone: Zone) -> Option<String> {
    let quoted = |dev: &str| format!("\"{dev}\"");
    match zone {
        Zone::Home => Some(quoted(LAN_BRIDGE)),
        Zone::Internet => Some(internet_devs(config)),
        Zone::Guest => guest_on(config).then(|| quoted(GUEST_BRIDGE)),
        Zone::Vpn => config.vpn.enabled.then(|| quoted(VPN_IFACE)),
        Zone::Router => None,
    }
}

fn proto_word(proto: Proto) -> &'static str {
    match proto {
        Proto::Tcp => "tcp",
        Proto::Udp => "udp",
        Proto::Both => "{ tcp, udp }",
    }
}

/// `ruleset` for `paths.run`: `leases`, `dns.log` and `blocklist.conf` live there.
pub fn all(config: &Config, run: &Path) -> Rendered {
    if !active(config) {
        return Rendered::default();
    }
    Rendered {
        nftables: nftables(config),
        meter: meter(config),
        docker: docker(config),
        networkd: networkd(config),
        dnsmasq: dnsmasq(config, run, tunnel::carries_dns(config)),
        hostapd: config.wifi.enabled.then(|| hostapd(config)),
        pppd: (config.wan.mode == WanMode::Pppoe).then(|| pppd(config)),
        tunnel: config.tunnel.enabled.then(|| tunnel::settings(config)),
        tc: tc(config),
    }
}

// ---- nftables ---------------------------------------------------------------

/// A name as an nftables comment, which may be 128 bytes long. Names are
/// limited in letters, and a letter can take four bytes.
fn comment(name: &str) -> &str {
    let mut end = name.len().min(120);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

fn user_rule(config: &Config, rule: &Rule) -> Option<String> {
    let mut line = String::new();
    if let Some(dev) = zone_dev(config, rule.from) {
        write!(line, "iifname {dev} ").unwrap();
    } else {
        return None;
    }
    match rule.to {
        Zone::Router => {}
        zone => write!(line, "oifname {} ", zone_dev(config, zone)?).unwrap(),
    }
    if !rule.source.is_empty() {
        write!(line, "ip saddr {} ", rule.source).unwrap();
    }
    if !rule.dest.is_empty() {
        write!(line, "ip daddr {} ", rule.dest).unwrap();
    }
    match (rule.proto, rule.port) {
        (Some(proto), 0) => write!(line, "meta l4proto {} ", proto_word(proto)).unwrap(),
        (Some(Proto::Both), port) => {
            write!(line, "meta l4proto {{ tcp, udp }} th dport {port} ").unwrap()
        }
        (Some(proto), port) => write!(line, "{} dport {port} ", proto_word(proto)).unwrap(),
        (None, _) => {}
    }
    let verdict = match rule.action {
        Action::Allow => "accept",
        Action::Drop => "drop",
        Action::Reject => "reject",
    };
    write!(line, "{verdict} comment \"{}\"", comment(&rule.name)).unwrap();
    Some(line)
}

pub fn nftables(config: &Config) -> String {
    let wan = wan_dev(config);
    let guest = guest_on(config);
    let vpn = config.vpn.enabled;
    let internet = internet_devs(config);
    let mut out = String::from(HEADER);
    // Replace the whole table in one transaction: declare it so the delete
    // cannot fail, delete it, then define it again.
    writeln!(
        out,
        "table inet {TABLE}\ndelete table inet {TABLE}\n\ntable inet {TABLE} {{"
    )
    .unwrap();

    let blocked: Vec<&str> = config
        .devices
        .iter()
        .filter(|rule| rule.blocked)
        .map(|rule| rule.mac.as_str())
        .collect();
    out.push_str("\tset blocked {\n\t\ttype ether_addr\n");
    if !blocked.is_empty() {
        writeln!(out, "\t\telements = {{ {} }}", blocked.join(", ")).unwrap();
    }
    out.push_str("\t}\n\n");
    // Beacon fills these as it goes: devices in their bedtime or cut off
    // by the data budget, and devices it slows for the data budget.
    out.push_str("\tset paused {\n\t\ttype ether_addr\n\t}\n\n");
    out.push_str("\tset slowed {\n\t\ttype ether_addr\n\t}\n\n");
    sets_for_limits(&mut out, Way::Up);
    // Uploads per device, by hardware address, so a device that changes its
    // address keeps its count. An element idle for a day is dropped.
    out.push_str("\tset acct_up {\n\t\ttype ether_addr\n\t\tsize 4096\n\t\tflags dynamic,timeout\n\t\ttimeout 1d\n\t}\n\n");
    out.push_str("\tcounter wan_dropped {\n\t}\n\n");
    // The whole line, both ways: devices, the router itself, its containers
    // and anything it carries for a VPN. Counted before anything is decided.
    out.push_str("\tcounter line_down {\n\t}\n\n\tcounter line_up {\n\t}\n\n");
    writeln!(
        out,
        "\tchain line_in {{\n\t\ttype filter hook prerouting priority -10; policy accept;\n\t\t{} counter name line_down\n\t}}\n",
        inward(config)
    )
    .unwrap();
    writeln!(
        out,
        "\tchain line_out {{\n\t\ttype filter hook postrouting priority -10; policy accept;\n\t\t{} counter name line_up\n\t}}\n",
        outward(config)
    )
    .unwrap();

    if config.tunnel.enabled {
        to_remote_server(config, &mut out);
    }

    if config.disguise.enabled {
        to_disguise(config, &mut out);
    }

    // Per-device uploads, counted before anything is decided. Downloads are
    // counted in `meter`, where the device's hardware address is known.
    out.push_str("\tchain account {\n\t\ttype filter hook forward priority -10; policy accept;\n");
    for outward in ways_out(config) {
        writeln!(
            out,
            "\t\tiifname {{ {} }} {outward} update @acct_up {{ ether saddr counter }}",
            home_bridges(config)
        )
        .unwrap();
    }
    out.push_str("\t}\n\n");

    // Marks what the router forwards from the internet, for the meter.
    out.push_str("\tchain from_internet_mark {\n\t\ttype filter hook forward priority -10; policy accept;\n");
    for inward in ways_in(config) {
        writeln!(
            out,
            "\t\t{inward} meta mark set meta mark | {FROM_INTERNET}"
        )
        .unwrap();
    }
    out.push_str("\t}\n\n");

    // What may reach the router itself. Only the internet side and guests
    // are restricted; other interfaces, such as Docker's, are left alone.
    out.push_str("\tchain input {\n\t\ttype filter hook input priority filter; policy accept;\n");
    out.push_str("\t\tct state established,related accept\n\t\tct state invalid drop\n\t\tiifname \"lo\" accept\n");
    let to_router = config
        .firewall
        .rules
        .iter()
        .filter(|rule| rule.enabled && rule.to == Zone::Router);
    for rule in to_router {
        if let Some(line) = user_rule(config, rule) {
            writeln!(out, "\t\t{line}").unwrap();
        }
    }
    if guest {
        writeln!(
            out,
            "\t\tiifname \"{GUEST_BRIDGE}\" meta l4proto {{ tcp, udp }} th dport 53 accept"
        )
        .unwrap();
        writeln!(out, "\t\tiifname \"{GUEST_BRIDGE}\" udp dport 67 accept").unwrap();
        writeln!(out, "\t\tiifname \"{GUEST_BRIDGE}\" drop").unwrap();
    }
    // In a shared subnet this interface is the home network too. The modem
    // is the public boundary; treating the bridge as hostile would drop DHCP,
    // DNS and management from every home device.
    if config.wan.mode != WanMode::Shared {
        writeln!(out, "\t\tiifname {internet} jump from_internet").unwrap();
    } else if config.tunnel.enabled {
        writeln!(out, "\t\tiifname \"{TUNNEL_IFACE}\" jump from_internet").unwrap();
    }
    out.push_str("\t}\n\n");

    out.push_str("\tchain from_internet {\n");
    if config.wan.ping {
        out.push_str("\t\ticmp type echo-request accept\n");
    } else {
        out.push_str("\t\ticmpv6 type echo-request drop\n");
    }
    // IPv6 does not work without its control messages.
    out.push_str("\t\tmeta l4proto ipv6-icmp accept\n");
    out.push_str("\t\tudp sport 67 udp dport 68 accept\n\t\tudp dport 546 accept\n");
    if vpn {
        writeln!(out, "\t\tudp dport {} accept", config.vpn.port).unwrap();
    }
    out.push_str("\t\tcounter name wan_dropped drop\n\t}\n\n");

    // What may pass through.
    out.push_str(
        "\tchain forward {\n\t\ttype filter hook forward priority filter; policy accept;\n",
    );
    if config.wan.mode == WanMode::Pppoe {
        writeln!(
            out,
            "\t\toifname \"{wan}\" tcp flags syn tcp option maxseg size set rt mtu"
        )
        .unwrap();
    } else if config.wan.mode == WanMode::Shared {
        writeln!(
            out,
            "\t\toifname \"{wan}\" tcp flags syn / syn,rst tcp option maxseg size set 1440"
        )
        .unwrap();
    }
    // Device rules come first so they also cut connections already open.
    // They hold only for traffic toward the internet: in a shared subnet
    // the modem's own frames to the home network never match.
    for outward in ways_out(config) {
        writeln!(out, "\t\tether saddr @blocked {outward} reject").unwrap();
        writeln!(out, "\t\tether saddr @paused {outward} reject").unwrap();
        writeln!(
            out,
            "\t\tiifname {{ {} }} {outward} jump limit_up",
            home_bridges(config)
        )
        .unwrap();
    }
    if config.tunnel.enabled {
        // What is meant for the remote server never leaves another way, also
        // on connections already open and while the server is away. The
        // tunnel carries no IPv6, so that is refused whatever was chosen. A
        // shared subnet has no IPv6 of Beacon's to refuse.
        let what = match (config.tunnel.fallback, config.wan.mode) {
            (Fallback::Block, _) => Some(""),
            (Fallback::Direct, WanMode::Shared) => None,
            (Fallback::Direct, _) => Some("meta nfproto ipv6 "),
        };
        if let Some(what) = what {
            writeln!(
                out,
                "\t\t{what}meta mark {} {} reject",
                tunnel::MARK,
                outward(config)
            )
            .unwrap();
        }
    }
    if config.disguise.enabled && config.disguise.no_quic {
        // Browsers then use TCP right away, where the disguise works. What
        // goes to the remote server needs none.
        writeln!(
            out,
            "\t\tiifname {{ {} }} {} udp dport 443 reject",
            home_devs(config),
            outward(config)
        )
        .unwrap();
    }
    let through = config
        .firewall
        .rules
        .iter()
        .filter(|rule| rule.enabled && rule.to != Zone::Router);
    for rule in through {
        if let Some(line) = user_rule(config, rule) {
            writeln!(out, "\t\t{line}").unwrap();
        }
    }
    out.push_str("\t\tct state established,related accept\n\t\tct state invalid drop\n");
    // Only what the user's own port forwards send on is let in from the
    // internet. A broad "was translated" rule would also let in whatever
    // Docker publishes, for guests and for the internet. From the home
    // network and the VPN everything is accepted below.
    for forward in config.firewall.forwards.iter().filter(|f| f.enabled) {
        for proto in protos(forward.proto) {
            writeln!(
                out,
                "\t\tiifname \"{wan}\" ip daddr {} {} dport {} ct status dnat accept comment \"{}\"",
                forward.to,
                proto_word(*proto),
                forward.to_port,
                comment(&forward.name)
            )
            .unwrap();
        }
    }
    writeln!(out, "\t\tiifname \"{LAN_BRIDGE}\" accept").unwrap();
    if vpn {
        writeln!(out, "\t\tiifname \"{VPN_IFACE}\" accept").unwrap();
    }
    if guest {
        writeln!(
            out,
            "\t\tiifname \"{GUEST_BRIDGE}\" oifname {internet} accept"
        )
        .unwrap();
        writeln!(out, "\t\tiifname \"{GUEST_BRIDGE}\" reject").unwrap();
    }
    writeln!(
        out,
        "\t\tiifname {internet} counter name wan_dropped drop\n\t}}\n"
    )
    .unwrap();

    writeln!(
        out,
        "\tchain limit_up {{\n{}\t}}\n",
        limits(config, Way::Up)
    )
    .unwrap();

    out.push_str(
        "\tchain prerouting {\n\t\ttype nat hook prerouting priority dstnat; policy accept;\n",
    );
    for forward in config.firewall.forwards.iter().filter(|f| f.enabled) {
        for proto in protos(forward.proto) {
            writeln!(
                out,
                "\t\tiifname \"{wan}\" {} dport {} dnat ip to {}:{} comment \"{}\"",
                proto_word(*proto),
                forward.port,
                forward.to,
                forward.to_port,
                comment(&forward.name)
            )
            .unwrap();
        }
    }
    out.push_str("\t}\n\n");
    out.push_str(
        "\tchain postrouting {\n\t\ttype nat hook postrouting priority srcnat; policy accept;\n",
    );
    // IPv4 only: the provider's IPv6 addresses are routed as they are.
    writeln!(
        out,
        "\t\tmeta nfproto ipv4 oifname {internet} masquerade\n\t}}\n}}"
    )
    .unwrap();
    out
}

/// Counts each home device's downloads by hardware address, and holds
/// them to its limits.
///
/// The bridge output hook sees only frames the router's own IP stack sends
/// into a home bridge, which is everything it routes there. Frames bridged
/// from one home device to another never pass it, and what the router
/// itself sends (DNS, DHCP, this page) comes from a home address and is
/// left out. "From outside" means from an address outside the home and
/// guest networks, so what VPN devices or the router's own containers send
/// a device counts as its download too. Only what was forwarded from the
/// internet, which `inet beacon` marks, is limited; nothing else is
/// dropped or changed.
pub fn meter(config: &Config) -> String {
    let mut homes = vec![lan_net(config).cidr()];
    if guest_on(config) {
        homes.push(guest_net(config).cidr());
    }
    let mut out = String::from(HEADER);
    writeln!(
        out,
        "table bridge {METER_TABLE}\ndelete table bridge {METER_TABLE}\n\ntable bridge {METER_TABLE} {{"
    )
    .unwrap();
    out.push_str("\tset acct_down {\n\t\ttype ether_addr\n\t\tsize 4096\n\t\tflags dynamic,timeout\n\t\ttimeout 1d\n\t}\n\n");
    out.push_str("\tset slowed {\n\t\ttype ether_addr\n\t}\n\n");
    sets_for_limits(&mut out, Way::Down);
    out.push_str("\tchain down {\n\t\ttype filter hook output priority 0; policy accept;\n");
    writeln!(
        out,
        "\t\tmeta obrname != {{ {} }} return",
        home_bridges(config)
    )
    .unwrap();
    // Broadcast and multicast are for no device in particular.
    out.push_str("\t\tether daddr & 01:00:00:00:00:00 == 01:00:00:00:00:00 return\n");
    writeln!(
        out,
        "\t\tether type ip ip saddr != {{ {} }} jump from_outside",
        homes.join(", ")
    )
    .unwrap();
    // A shared subnet carries no IPv6 of Beacon's. Elsewhere, what the
    // router itself sends from a global IPv6 address (DNS answers, for one)
    // counts as a download too; it is small.
    if config.wan.ipv6 && config.wan.mode != WanMode::Shared {
        out.push_str("\t\tether type ip6 ip6 saddr != fe80::/10 jump from_outside\n");
    }
    // Counted before it is limited: what is dropped here has already
    // crossed the provider's line.
    writeln!(
        out,
        "\t}}\n\n\tchain from_outside {{\n\t\tupdate @acct_down {{ ether daddr counter }}\n\t\tmeta mark & {FROM_INTERNET} == 0 return\n{}\t}}\n}}",
        limits(config, Way::Down)
    )
    .unwrap();
    out
}

/// The devices Beacon holds back for now, by hardware address: the sets
/// it fills as it goes, which every reload of the rules empties.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Enforced {
    /// No internet: their bedtime, or the data budget's block.
    pub paused: Vec<String>,
    /// Slowed for the data budget.
    pub slowed: Vec<String>,
}

impl Enforced {
    pub fn is_empty(&self) -> bool {
        self.paused.is_empty() && self.slowed.is_empty()
    }

    /// How a device is held back now.
    pub fn held(&self, mac: &str) -> Held {
        let has = |list: &[String]| list.iter().any(|held| held == mac);
        if has(&self.paused) {
            Held::Paused
        } else if has(&self.slowed) {
            Held::Slowed
        } else {
            Held::None
        }
    }
}

/// What puts `enforced` in place: a script for the main table, and one for
/// the meter's half of the slowing. They are separate so that a missing
/// meter cannot keep a pause from taking hold.
pub fn enforced(enforced: &Enforced) -> (String, String) {
    let fill = |family: &str, table: &str, set: &str, macs: &[String]| {
        let mut out = format!("flush set {family} {table} {set}\n");
        if !macs.is_empty() {
            writeln!(
                out,
                "add element {family} {table} {set} {{ {} }}",
                macs.join(", ")
            )
            .unwrap();
        }
        out
    };
    (
        fill("inet", TABLE, "paused", &enforced.paused)
            + &fill("inet", TABLE, "slowed", &enforced.slowed),
        fill("bridge", METER_TABLE, "slowed", &enforced.slowed),
    )
}

/// A direction of a device's internet traffic, as the rules see it.
#[derive(Clone, Copy)]
enum Way {
    Up,
    Down,
}

impl Way {
    fn word(self) -> &'static str {
        match self {
            Way::Up => "up",
            Way::Down => "down",
        }
    }

    /// Where the device's hardware address is in its frames this way.
    fn device(self) -> &'static str {
        match self {
            Way::Up => "ether saddr",
            Way::Down => "ether daddr",
        }
    }
}

/// A speed in Mb/s as a policer. nftables counts in bytes, so 1 Mb/s is
/// 125 kB/s. The kernel's bucket holds a second at that speed plus the
/// burst, a quarter second more, so a device that has been quiet can go
/// that much over before it is held; measured over a few seconds it reads
/// about a third over its limit.
fn policer(mbit: u32) -> String {
    format!(
        "limit rate over {} kbytes/second burst {} bytes",
        mbit * 125,
        mbit * 31_250
    )
}

/// Each device's own policer for the house default and for the data
/// budget's slowing, made as its traffic first passes. An element idle for
/// an hour is dropped.
fn sets_for_limits(out: &mut String, way: Way) {
    for name in ["rate", "slow"] {
        writeln!(
            out,
            "\tset {name}_{} {{\n\t\ttype ether_addr\n\t\tsize 4096\n\t\tflags dynamic,timeout\n\t\ttimeout 1h\n\t}}\n",
            way.word()
        )
        .unwrap();
    }
}

/// The rules that hold devices to their speed one way, each a line of a
/// chain. A device's own limit, else the house default unless it is marked
/// unlimited or is an access point, and, on top, the data budget's
/// slowing: the slowest wins.
/// Every rule names one device or a set, and only drops.
fn limits(config: &Config, way: Way) -> String {
    let (device, word) = (way.device(), way.word());
    let mut out = String::new();
    let mut exempt = Vec::new();
    for rule in &config.devices {
        if let Some((down, up)) = rule.own_limit() {
            let mbit = match way {
                Way::Up => up,
                Way::Down => down,
            };
            writeln!(out, "\t\t{device} {} {} drop", rule.mac, policer(mbit)).unwrap();
        }
        // An access point that hides its devices behind its own address
        // would share one default among all of them: it has none.
        if rule.own_limit().is_some() || rule.unlimited || rule.role == DeviceRole::Ap {
            exempt.push(rule.mac.as_str());
        }
    }
    let default = config.qos.default_limit_mbit;
    if default > 0 {
        out.push_str("\t\t");
        if !exempt.is_empty() {
            write!(out, "{device} != {{ {} }} ", exempt.join(", ")).unwrap();
        }
        writeln!(
            out,
            "update @rate_{word} {{ {device} {} }} drop",
            policer(default)
        )
        .unwrap();
    }
    writeln!(
        out,
        "\t\t{device} @slowed update @slow_{word} {{ {device} {} }} drop",
        policer(config.budget.slow_mbit)
    )
    .unwrap();
    out
}

/// Bridge-level L2 MAC NAT for `WanMode::Shared`.
///
/// Some USB Ethernet adapters (for example `35b5:3500` Naxiang SZNX `cdc_ether`)
/// keep a single-MAC hardware RX filter locked onto whichever source MAC last
/// transmitted a frame and ignore `IFF_PROMISC`. Rewriting every frame leaving
/// the shared WAN bridge port to `bridge_mac` keeps the hardware filter locked
/// onto the bridge MAC while translating unicast return traffic back to each
/// LAN host's real MAC via `@ip_to_mac` / `@ip6_to_mac`.
pub fn bridge_nat(config: &Config, bridge_mac: &str) -> String {
    if config.wan.mode != WanMode::Shared || config.wan.iface.is_empty() || bridge_mac.is_empty()
    {
        return String::new();
    }
    let wan = &config.wan.iface;
    let lan_addr = &config.lan.address;
    let mut out = String::new();
    // Create the table, maps, and base chains if absent, then flush and
    // repopulate only the chains so learned @ip_to_mac/@ip6_to_mac entries
    // survive config reloads.
    writeln!(out, "\ntable bridge {TABLE} {{").unwrap();
    out.push_str(
        "\tmap ip_to_mac {\n\t\ttype ipv4_addr : ether_addr\n\t\tsize 4096\n\t\tflags dynamic, timeout\n\t\ttimeout 1h\n\t}\n\n",
    );
    out.push_str(
        "\tmap ip6_to_mac {\n\t\ttype ipv6_addr : ether_addr\n\t\tsize 4096\n\t\tflags dynamic, timeout\n\t\ttimeout 1h\n\t}\n\n",
    );
    out.push_str(
        "\tchain prerouting {\n\t\ttype filter hook prerouting priority dstnat; policy accept;\n\t}\n\n",
    );
    out.push_str(
        "\tchain postrouting {\n\t\ttype filter hook postrouting priority srcnat; policy accept;\n\t}\n}\n\n",
    );
    writeln!(
        out,
        "flush chain bridge {TABLE} prerouting\nflush chain bridge {TABLE} postrouting\n\ntable bridge {TABLE} {{"
    )
    .unwrap();
    out.push_str("\tchain prerouting {\n");
    writeln!(out, "\t\tiifname \"{wan}\" ether saddr {bridge_mac} drop").unwrap();
    writeln!(
        out,
        "\t\tmeta ibrname \"{LAN_BRIDGE}\" iifname != \"{wan}\" ip saddr != {{ 0.0.0.0, {lan_addr} }} update @ip_to_mac {{ ip saddr : ether saddr }}"
    )
    .unwrap();
    writeln!(
        out,
        "\t\tmeta ibrname \"{LAN_BRIDGE}\" iifname != \"{wan}\" arp saddr ip != {{ 0.0.0.0, {lan_addr} }} update @ip_to_mac {{ arp saddr ip : ether saddr }}"
    )
    .unwrap();
    writeln!(
        out,
        "\t\tmeta ibrname \"{LAN_BRIDGE}\" iifname != \"{wan}\" ip6 saddr != :: update @ip6_to_mac {{ ip6 saddr : ether saddr }}"
    )
    .unwrap();
    writeln!(
        out,
        "\t\tiifname \"{wan}\" ether daddr {bridge_mac} ether daddr set ip daddr map @ip_to_mac"
    )
    .unwrap();
    writeln!(
        out,
        "\t\tiifname \"{wan}\" ether daddr {bridge_mac} ether daddr set ip6 daddr map @ip6_to_mac"
    )
    .unwrap();
    writeln!(
        out,
        "\t\tiifname \"{wan}\" ether daddr {bridge_mac} arp daddr ether set arp daddr ip map @ip_to_mac"
    )
    .unwrap();
    writeln!(
        out,
        "\t\tiifname \"{wan}\" ether daddr {bridge_mac} ether daddr set arp daddr ip map @ip_to_mac"
    )
    .unwrap();
    out.push_str("\t}\n\n");
    out.push_str("\tchain postrouting {\n");
    writeln!(
        out,
        "\t\toifname \"{wan}\" arp saddr ether set {bridge_mac}"
    )
    .unwrap();
    writeln!(out, "\t\toifname \"{wan}\" ether saddr set {bridge_mac}").unwrap();
    out.push_str("\t}\n}\n");
    out
}

/// Marks what goes to the remote server. Routing sends marked traffic there;
/// see `tunnel::steer`.
fn to_remote_server(config: &Config, out: &mut String) {
    let mark = tunnel::MARK;
    let everyone = config.tunnel.who == TunnelUse::Everyone;
    if !everyone {
        let chosen: Vec<&str> = config
            .devices
            .iter()
            .filter(|rule| rule.tunnel)
            .map(|rule| rule.mac.as_str())
            .collect();
        out.push_str("\tset tunnelled {\n\t\ttype ether_addr\n");
        if !chosen.is_empty() {
            writeln!(out, "\t\telements = {{ {} }}", chosen.join(", ")).unwrap();
        }
        out.push_str("\t}\n\n");
    }
    out.push_str(
        "\tchain tunnel {\n\t\ttype filter hook prerouting priority mangle; policy accept;\n",
    );
    // Answers go back the way the question came, as for a port forward.
    out.push_str("\t\tct direction reply return\n");
    // Networks the person has given a route of their own.
    for route in config.routes.iter().filter(|r| r.enabled) {
        writeln!(out, "\t\tip daddr {} return", route.dest).unwrap();
    }
    // In a shared subnet the internet's own connections, such as those to a
    // port forward, come in on the home bridge too. Those are not the home's.
    let home = match config.wan.mode {
        WanMode::Shared => format!(
            "iifname \"{LAN_BRIDGE}\" ip saddr {}",
            lan_net(config).cidr()
        ),
        _ => format!("iifname \"{LAN_BRIDGE}\""),
    };
    if everyone {
        writeln!(out, "\t\t{home} meta mark set {mark}").unwrap();
        if config.vpn.enabled {
            writeln!(out, "\t\tiifname \"{VPN_IFACE}\" meta mark set {mark}").unwrap();
        }
    } else {
        writeln!(
            out,
            "\t\t{home} ether saddr @tunnelled meta mark set {mark}"
        )
        .unwrap();
    }
    if config.tunnel.guests && guest_on(config) {
        writeln!(out, "\t\tiifname \"{GUEST_BRIDGE}\" meta mark set {mark}").unwrap();
    }
    out.push_str("\t}\n\n");
}

/// Hands the first packets of the home's HTTPS connections to `disguise`.
/// They are taken after address translation, since what is sent instead
/// goes straight out. Beacon's own connections, the one to the remote
/// server among them, are left alone.
fn to_disguise(config: &Config, out: &mut String) {
    let mark = disguise::HOME_MARK;
    writeln!(
        out,
        "\tchain disguise_mark {{\n\t\ttype filter hook forward priority 5; policy accept;\n\t\tiifname {{ {} }} {} tcp dport 443 meta mark set meta mark | {mark}\n\t}}\n",
        home_devs(config),
        outward(config)
    )
    .unwrap();
    // `bypass`: without anyone to take them they go out as they are. A
    // kernel that does not count packets says 0, which matches nothing.
    writeln!(
        out,
        "\tchain disguise {{\n\t\ttype filter hook postrouting priority 110; policy accept;\n\t\tmeta mark & {mark} != 0 tcp dport 443 ct direction original ct original packets 1-10 queue num {} bypass\n\t}}\n",
        disguise::QUEUE
    )
    .unwrap();
    // What comes back from there belongs to a connection the kernel knows
    // under its home address. It must not take it for a new one.
    writeln!(
        out,
        "\tchain disguised {{\n\t\ttype filter hook output priority raw; policy accept;\n\t\tmeta mark {:#x} notrack\n\t}}\n",
        disguise::SENT_MARK
    )
    .unwrap();
}

/// Docker sets the kernel's forwarding policy to drop, which would stop a
/// router routing. Its `DOCKER-USER` chain is the documented place to let
/// other traffic through; ours is a chain it jumps to.
pub fn docker(config: &Config) -> String {
    let mut devs = vec![LAN_BRIDGE];
    if guest_on(config) {
        devs.push(GUEST_BRIDGE);
    }
    if config.vpn.enabled {
        devs.push(VPN_IFACE);
    }
    let set = devs
        .iter()
        .map(|d| format!("\"{d}\""))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{HEADER}add chain ip filter BEACON\nflush chain ip filter BEACON\n\
         add rule ip filter BEACON iifname {{ {set} }} accept\n\
         add rule ip filter BEACON oifname {{ {set} }} accept\n"
    )
}

// ---- systemd-networkd -------------------------------------------------------

/// Unit files, named so they sort before a distribution's own.
pub fn networkd(config: &Config) -> Vec<(String, String)> {
    let mut files = Vec::new();
    let lan = lan_net(config);
    let wan = &config.wan;

    let mut unit = format!(
        "{HEADER}[Match]\nName={}\n\n[Link]\nMTUBytes={}\n",
        wan.iface, wan.mtu
    );
    if !wan.mac.is_empty() {
        writeln!(unit, "MACAddress={}", wan.mac).unwrap();
    }
    unit.push_str("\n[Network]\n");
    match wan.mode {
        WanMode::Dhcp => {
            writeln!(unit, "DHCP={}", if wan.ipv6 { "yes" } else { "ipv4" }).unwrap();
        }
        WanMode::Static => {
            writeln!(unit, "Address={}\nGateway={}", wan.address, wan.gateway).unwrap();
            for server in &config.dns.upstream {
                writeln!(unit, "DNS={server}").unwrap();
            }
        }
        // pppd brings up ppp0 on top; the port itself carries no address.
        WanMode::Pppoe => unit.push_str("LinkLocalAddressing=no\n"),
        WanMode::Shared => {
            writeln!(unit, "Bridge={LAN_BRIDGE}\nLinkLocalAddressing=no").unwrap();
        }
    }
    if wan.mode != WanMode::Pppoe {
        writeln!(unit, "IPv6AcceptRA={}", if wan.ipv6 { "yes" } else { "no" }).unwrap();
    }
    let on_wan_side = |via: &str| via.parse().map(|ip| !lan.contains(ip)).unwrap_or(false);
    for route in config
        .routes
        .iter()
        .filter(|r| r.enabled && on_wan_side(&r.via))
    {
        writeln!(
            unit,
            "\n[Route]\nDestination={}\nGateway={}",
            route.dest, route.via
        )
        .unwrap();
    }
    files.push(("10-beacon-wan.network".to_owned(), unit));

    let bridge = |name: &str| format!("{HEADER}[NetDev]\nName={name}\nKind=bridge\n");
    files.push(("10-beacon-lan.netdev".to_owned(), bridge(LAN_BRIDGE)));
    let mut unit = format!(
        "{HEADER}[Match]\nName={LAN_BRIDGE}\n\n[Network]\nAddress={}/{}\nConfigureWithoutCarrier=yes\n",
        config.lan.address, config.lan.prefix
    );
    if wan.mode == WanMode::Shared {
        writeln!(unit, "Gateway={}\nIPv6AcceptRA=no", wan.gateway).unwrap();
        for server in &config.dns.upstream {
            writeln!(unit, "DNS={server}").unwrap();
        }
    } else if wan.ipv6 && wan.mode != WanMode::Pppoe {
        // Share the provider's IPv6 prefix with the house.
        unit.push_str("IPv6SendRA=yes\nDHCPPrefixDelegation=yes\n");
        // Without this it also passes on the provider's DNS servers, and
        // devices that use those get around the blocking. They have the
        // router for DNS from their IPv4 address.
        unit.push_str("\n[IPv6SendRA]\nEmitDNS=no\n");
    }
    for route in config
        .routes
        .iter()
        .filter(|r| r.enabled && !on_wan_side(&r.via))
    {
        writeln!(
            unit,
            "\n[Route]\nDestination={}\nGateway={}",
            route.dest, route.via
        )
        .unwrap();
    }
    files.push(("10-beacon-lan.network".to_owned(), unit));
    for port in &config.lan.ifaces {
        files.push((
            format!("10-beacon-port-{port}.network"),
            format!("{HEADER}[Match]\nName={port}\n\n[Network]\nBridge={LAN_BRIDGE}\n"),
        ));
    }

    if guest_on(config) {
        files.push(("10-beacon-guest.netdev".to_owned(), bridge(GUEST_BRIDGE)));
        files.push((
            "10-beacon-guest.network".to_owned(),
            format!(
                "{HEADER}[Match]\nName={GUEST_BRIDGE}\n\n[Network]\nAddress={}/24\nConfigureWithoutCarrier=yes\n",
                config.wifi.guest.address
            ),
        ));
    }

    if config.vpn.enabled {
        let vpn = &config.vpn;
        let mut unit = format!(
            "{HEADER}[NetDev]\nName={VPN_IFACE}\nKind=wireguard\n\n[WireGuard]\nListenPort={}\nPrivateKey={}\n",
            vpn.port, vpn.private_key
        );
        for peer in vpn.peers.iter().filter(|p| p.enabled) {
            writeln!(
                unit,
                "\n# {}\n[WireGuardPeer]\nPublicKey={}\nAllowedIPs={}/32",
                peer.name, peer.public_key, peer.address
            )
            .unwrap();
        }
        // The key is in this file: `secret_file` keeps it from other users.
        files.push(("10-beacon-vpn.netdev".to_owned(), unit));
        files.push((
            "10-beacon-vpn.network".to_owned(),
            format!(
                "{HEADER}[Match]\nName={VPN_IFACE}\n\n[Network]\nAddress={}/24\n",
                vpn.address
            ),
        ));
    }
    files
}

/// Files that hold a key and must not be world-readable.
pub fn secret_file(name: &str) -> bool {
    name == "10-beacon-vpn.netdev"
}

// ---- dnsmasq ----------------------------------------------------------------

fn pool(out: &mut String, tag: &str, net: Net, start: &str, end: &str, hours: u32) {
    writeln!(
        out,
        "dhcp-range=set:{tag},{start},{end},{},{hours}h",
        net.mask()
    )
    .unwrap();
    writeln!(out, "dhcp-option=tag:{tag},option:router,{}", net.addr).unwrap();
    writeln!(out, "dhcp-option=tag:{tag},option:dns-server,{}", net.addr).unwrap();
}

/// Addresses 100 to 200 of a /24, for the guest network, or 2 to 99 when
/// the router itself is among those.
fn guest_pool(net: Net) -> (String, String) {
    let base = u32::from(net.base());
    let at = |host: u32| std::net::Ipv4Addr::from(base + host).to_string();
    if (100..=200).contains(&(u32::from(net.addr) - base)) {
        (at(2), at(99))
    } else {
        (at(100), at(200))
    }
}

/// With `far`, names are looked up through the remote server.
pub fn dnsmasq(config: &Config, run: &Path, far: bool) -> String {
    let lan = lan_net(config);
    let domain = &config.lan.domain;
    let mut out = String::from(HEADER);
    // Listen on the home side only, and leave the machine's own resolver alone.
    writeln!(out, "interface={LAN_BRIDGE}").unwrap();
    if guest_on(config) {
        writeln!(out, "interface={GUEST_BRIDGE}").unwrap();
    }
    if config.vpn.enabled {
        // Devices on the VPN use the router for names too.
        writeln!(out, "interface={VPN_IFACE}").unwrap();
    }
    out.push_str("except-interface=lo\nbind-dynamic\n");
    // dnsmasq must write the lease file and log in Beacon's own folder.
    out.push_str("user=root\n");
    out.push_str("domain-needed\nbogus-priv\nno-resolv\nno-hosts\ncache-size=10000\n");
    if !config.wan.ipv6 {
        out.push_str("filter-AAAA\n");
    }
    if far {
        writeln!(out, "server=127.0.0.1#{}", tunnel::DNS_PORT).unwrap();
    } else {
        for server in &config.dns.upstream {
            writeln!(out, "server={server}").unwrap();
        }
    }
    writeln!(out, "domain={domain}\nlocal=/{domain}/\nexpand-hosts").unwrap();
    writeln!(out, "host-record=router.{domain},{}", lan.addr).unwrap();
    for record in &config.dns.records {
        match record.name.strip_prefix("*.") {
            // dnsmasq's `address=/name/` covers the name and all under it.
            Some(under) => writeln!(out, "address=/{under}/{}", record.ip).unwrap(),
            None => writeln!(out, "host-record={},{}", record.name, record.ip).unwrap(),
        }
    }
    for name in &config.dns.deny {
        writeln!(out, "address=/{name}/#").unwrap();
    }
    if config.dns.block_ads || config.dns.block_adult || !config.dns.lists.is_empty() {
        writeln!(out, "conf-file={}", run.join("blocklist.conf").display()).unwrap();
    }
    // A blocked name takes everything under it along. An allowed one under
    // it is asked for as usual: the more exact setting wins.
    for name in &config.dns.allow {
        if !config.dns.deny.contains(name) {
            writeln!(out, "server=/{name}/#").unwrap();
        }
    }
    writeln!(
        out,
        "log-queries\nlog-facility={}",
        run.join("dns.log").display()
    )
    .unwrap();

    if config.dhcp.enabled {
        out.push_str("dhcp-authoritative\n");
        writeln!(out, "dhcp-leasefile={}", run.join("leases").display()).unwrap();
        pool(
            &mut out,
            "home",
            lan,
            &config.dhcp.start,
            &config.dhcp.end,
            config.dhcp.lease_hours,
        );
        writeln!(out, "dhcp-option=tag:home,option:domain-name,{domain}").unwrap();
        // A device with several addresses has one rule per address, all
        // with its fixed address. They go on one line: two lines claiming
        // one address make dnsmasq refuse the second.
        let mut fixed: Vec<(&str, Vec<&str>)> = Vec::new();
        for rule in config.devices.iter().filter(|r| !r.fixed_ip.is_empty()) {
            match fixed.iter_mut().find(|(ip, _)| *ip == rule.fixed_ip) {
                Some((_, macs)) => macs.push(&rule.mac),
                None => fixed.push((&rule.fixed_ip, vec![&rule.mac])),
            }
        }
        for (ip, macs) in fixed {
            writeln!(out, "dhcp-host={},{ip}", macs.join(",")).unwrap();
        }
        if guest_on(config) {
            let net = guest_net(config);
            let (start, end) = guest_pool(net);
            pool(&mut out, "guest", net, &start, &end, 2);
        }
    }
    out
}

// ---- hostapd ----------------------------------------------------------------

fn security(out: &mut String, security: WifiSecurity, password: &str) {
    let (mgmt, mfp) = match security {
        WifiSecurity::Wpa2 => ("WPA-PSK", 0),
        WifiSecurity::Wpa3 => ("SAE", 2),
        WifiSecurity::Mixed => ("WPA-PSK SAE", 1),
    };
    writeln!(
        out,
        "wpa=2\nwpa_key_mgmt={mgmt}\nrsn_pairwise=CCMP\nieee80211w={mfp}"
    )
    .unwrap();
    if security != WifiSecurity::Wpa2 {
        out.push_str("sae_require_mfp=1\n");
    }
    writeln!(out, "wpa_passphrase={password}").unwrap();
}

/// Whether the 40 MHz partner channel sits above the primary one.
fn partner_above(band: Band, channel: u16) -> bool {
    match band {
        Band::G2 => channel <= 7,
        // 5 GHz pairs are fixed: 36+40, 44+48, 149+153, 157+161.
        Band::G5 => matches!(channel, 36 | 44 | 149 | 157),
    }
}

/// The centre channel of the 80 MHz block a 5 GHz channel belongs to.
fn centre_80(channel: u16) -> u16 {
    if channel < 100 {
        42
    } else {
        155
    }
}

pub fn hostapd(config: &Config) -> String {
    let wifi = &config.wifi;
    let mut out = String::from(HEADER);
    writeln!(
        out,
        "interface={}\nbridge={LAN_BRIDGE}\ndriver=nl80211",
        wifi.iface
    )
    .unwrap();
    writeln!(out, "ssid={}\nutf8_ssid=1", wifi.ssid).unwrap();
    writeln!(out, "country_code={}\nieee80211d=1", wifi.country).unwrap();
    writeln!(
        out,
        "hw_mode={}\nchannel={}",
        if wifi.band == Band::G2 { "g" } else { "a" },
        wifi.channel
    )
    .unwrap();
    out.push_str("ieee80211n=1\nwmm_enabled=1\n");
    if wifi.width >= 40 {
        let sign = if partner_above(wifi.band, wifi.channel) {
            '+'
        } else {
            '-'
        };
        writeln!(out, "ht_capab=[HT40{sign}][SHORT-GI-20][SHORT-GI-40]").unwrap();
    }
    if wifi.band == Band::G5 {
        out.push_str("ieee80211ac=1\n");
        if wifi.width == 80 {
            writeln!(
                out,
                "vht_oper_chwidth=1\nvht_oper_centr_freq_seg0_idx={}",
                centre_80(wifi.channel)
            )
            .unwrap();
        } else {
            out.push_str("vht_oper_chwidth=0\n");
        }
    }
    writeln!(out, "ignore_broadcast_ssid={}", u8::from(wifi.hidden)).unwrap();
    security(&mut out, wifi.security, &wifi.password);
    if wifi.guest.enabled {
        writeln!(
            out,
            "\nbss={GUEST_AP}\nbridge={GUEST_BRIDGE}\nssid={}\nutf8_ssid=1",
            wifi.guest.ssid
        )
        .unwrap();
        // Guests cannot see each other either.
        out.push_str("ap_isolate=1\n");
        security(&mut out, wifi.security, &wifi.guest.password);
    }
    out
}

// ---- pppd and tc ------------------------------------------------------------

/// One word in a pppd options file.
fn ppp_word(word: &str) -> String {
    format!("\"{}\"", word.replace('\\', "\\\\"))
}

pub fn pppd(config: &Config) -> String {
    let wan = &config.wan;
    // "nic-" says it is a port, whatever it is called.
    let nic = format!("nic-{}", wan.iface);
    let (user, password) = (ppp_word(&wan.username), ppp_word(&wan.password));
    let mut args: Vec<&str> = vec![
        "plugin",
        "pppoe.so",
        &nic,
        "user",
        &user,
        "password",
        &password,
        "ifname",
        PPP_IFACE,
        "noauth",
        "defaultroute",
        "persist",
        "maxfail",
        "0",
        "nodetach",
        "noipdefault",
        "hide-password",
        "lcp-echo-interval",
        "10",
        "lcp-echo-failure",
        "3",
    ];
    // PPPoE takes 8 bytes of every packet.
    let mtu = wan.mtu.min(1492).to_string();
    args.extend(["mtu", &mtu, "mru", &mtu]);
    if wan.ipv6 {
        args.push("+ipv6");
    }
    format!("{HEADER}{}\n", args.join("\n"))
}

pub fn tc(config: &Config) -> Vec<Vec<String>> {
    if config.wan.mode == WanMode::Shared {
        return shared_tc(config);
    }
    let wan = wan_dev(config);
    let line = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    if !config.qos.enabled {
        return vec![
            line(&["qdisc", "del", "dev", wan, "root"]),
            line(&["qdisc", "del", "dev", LAN_BRIDGE, "root"]),
        ];
    }
    // Shape a little under the line's speed so the queue forms here, where
    // it can be shared fairly, and not in the provider's equipment.
    let (down, up) = config.line_kbit();
    let rate = |kbit: u64| format!("{kbit}kbit");
    vec![
        line(&[
            "qdisc",
            "replace",
            "dev",
            wan,
            "root",
            "cake",
            "bandwidth",
            &rate(up),
            "nat",
        ]),
        line(&[
            "qdisc",
            "replace",
            "dev",
            LAN_BRIDGE,
            "root",
            "cake",
            "bandwidth",
            &rate(down),
        ]),
    ]
}

/// Fair sharing with the modem on the home subnet. The modem's port carries
/// the home's own traffic as well as the internet's, so CAKE cannot have the
/// whole port: only what goes to, or comes from, an address outside the home
/// is sent through it. A device on the modem's own Wi-Fi enters and leaves by
/// this port, but each of its packets has an outside address only once: on
/// the way out to the modem, and on the way in from it.
///
/// Empty when it is off. `shape` takes away what was there before, so these
/// only add, and fail where someone else's queue is in the way.
fn shared_tc(config: &Config) -> Vec<Vec<String>> {
    if !config.qos.enabled {
        return Vec::new();
    }
    let port = &config.wan.iface;
    let (down, up) = config.line_kbit();
    // A device gets its share first, whatever it does with it, and then each
    // of its connections. That holds only within one class of traffic, and a
    // sender chooses its class, so there is one. `nat` finds the device
    // behind the router's address. `overhead`: what a line spends on a packet
    // besides the packet, at most, but for ATM's cells; `line_share` leaves
    // room for those.
    let cake = |kbit: u64, hosts: &str| {
        format!("cake bandwidth {kbit}kbit besteffort {hosts} nat overhead 44")
    };
    // Never the internet's: the home network, devices that gave themselves
    // an address, and networks behind another device at home.
    let lan = lan_net(config);
    let mut local = vec![lan.cidr(), "169.254.0.0/16".to_owned()];
    let at_home =
        |via: &str| via != config.wan.gateway && via.parse().is_ok_and(|ip| lan.contains(ip));
    let routes = config
        .routes
        .iter()
        .filter(|r| r.enabled && at_home(&r.via));
    local.extend(routes.map(|r| r.dest.clone()));
    // Multicast, and broadcast to everyone.
    let groups = "224.0.0.0/3";

    let mut lines = vec![
        format!(
            "qdisc add dev {DOWN_IFACE} root handle {QUEUE_HANDLE} {} ingress",
            cake(down, "dual-dsthost")
        ),
        // The internet's band goes first: it is held to the line's speed, so
        // it takes next to nothing from the other, which has the port's full
        // speed. Whatever no filter picks is the home's own.
        format!(
            "qdisc add dev {port} root handle {QUEUE_HANDLE} prio bands 2 priomap{}",
            " 1".repeat(16)
        ),
        format!("qdisc add dev {port} parent {QUEUE_HANDLE}2 fq_codel"),
        // Not on an ifb as downloads are: on the way to one the kernel forgets
        // which connection a packet is of, and from its outside addresses
        // alone `nat` cannot tell who sent it.
        format!(
            "qdisc add dev {port} parent {QUEUE_HANDLE}1 {}",
            cake(up, "dual-srchost")
        ),
        format!("qdisc add dev {port} ingress_block {FILTER_BLOCK} ingress"),
    ];
    // The first filter that fits decides, and the last one takes the rest.
    let mut filters = |on: String, keys: Vec<String>, home: &str, internet: &str| {
        for (i, key) in keys.iter().enumerate() {
            let pref = i + 1;
            lines.push(format!(
                "filter add {on} protocol ip pref {pref} flower {key} {home}"
            ));
        }
        let pref = keys.len() + 1;
        lines.push(format!(
            "filter add {on} protocol ip pref {pref} flower {internet}"
        ));
    };
    let keys = |way: &str| {
        let mut keys: Vec<_> = local.iter().map(|net| format!("{way} {net}")).collect();
        keys.push(format!("dst_ip {groups}"));
        keys
    };
    filters(
        format!("dev {port} parent {QUEUE_HANDLE}"),
        keys("dst_ip"),
        &format!("classid {QUEUE_HANDLE}2"),
        &format!("classid {QUEUE_HANDLE}1"),
    );
    filters(
        format!("block {FILTER_BLOCK}"),
        keys("src_ip"),
        "action pass",
        &format!("action mirred egress redirect dev {DOWN_IFACE}"),
    );
    let words = |line: String| line.split(' ').map(str::to_owned).collect();
    lines.into_iter().map(words).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use beacon_proto::net::{Forward, Peer, Route};

    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

    /// One chain of a rendered table, from its name to its closing brace.
    fn chain<'a>(text: &'a str, name: &str) -> &'a str {
        let start = text.find(&format!("chain {name} {{")).unwrap();
        &text[start..start + text[start..].find("\t}").unwrap()]
    }

    fn router() -> Config {
        let mut config = Config::default();
        config.wan.iface = "enp1s0".into();
        config.lan.ifaces = vec!["enp2s0".into(), "enp3s0".into()];
        config
    }

    fn full() -> Config {
        let mut config = router();
        config.wifi.enabled = true;
        config.wifi.iface = "wlan0".into();
        config.wifi.password = "correct horse".into();
        config.wifi.country = "DE".into();
        config.wifi.guest.enabled = true;
        config.wifi.guest.password = "guests only".into();
        config.vpn.enabled = true;
        config.vpn.private_key = KEY.into();
        config.vpn.public_key = KEY.into();
        config.vpn.peers.push(Peer {
            id: 1,
            name: "Phone".into(),
            public_key: KEY.into(),
            address: "10.8.0.2".into(),
            enabled: true,
        });
        config.firewall.forwards.push(Forward {
            id: 2,
            name: "Jellyfin".into(),
            proto: Proto::Both,
            port: 8096,
            to: "192.168.1.10".into(),
            to_port: 8096,
            enabled: true,
        });
        config.firewall.rules.push(Rule {
            id: 3,
            name: "Camera stays home".into(),
            action: Action::Drop,
            from: Zone::Home,
            to: Zone::Internet,
            source: "192.168.1.80".into(),
            enabled: true,
            ..Rule::default()
        });
        config.firewall.rules.push(Rule {
            id: 4,
            name: "SSH from outside".into(),
            action: Action::Allow,
            from: Zone::Internet,
            to: Zone::Router,
            proto: Some(Proto::Tcp),
            port: 22,
            enabled: true,
            ..Rule::default()
        });
        let rule = config.rule_mut("aa:bb:cc:00:11:22");
        rule.blocked = true;
        let rule = config.rule_mut("aa:bb:cc:00:11:33");
        rule.fixed_ip = "192.168.1.42".into();
        rule.limit_mbit = 8;
        config.dns.block_ads = true;
        config.dns.deny = vec!["ads.example".into()];
        config.qos.enabled = true;
        config.qos.down_mbit = 100.0;
        config.qos.up_mbit = 20.0;
        config.routes.push(Route {
            id: 5,
            dest: "10.20.0.0/16".into(),
            via: "192.168.1.2".into(),
            enabled: true,
        });
        crate::validate::check(config).unwrap()
    }

    #[test]
    fn nothing_is_rendered_until_ports_are_chosen() {
        assert_eq!(
            all(&Config::default(), Path::new("/run")),
            Rendered::default()
        );
        assert!(active(&router()));
    }

    #[test]
    fn the_firewall_closes_the_internet_side_and_opens_what_was_asked() {
        let text = nftables(&full());
        // Replaced as one transaction.
        assert!(text.contains("table inet beacon\ndelete table inet beacon\n"));
        assert!(text.contains("elements = { aa:bb:cc:00:11:22 }"));
        assert!(text.contains("meta nfproto ipv4 oifname \"enp1s0\" masquerade"));
        assert!(text.contains(
            "iifname \"enp1s0\" tcp dport 8096 dnat ip to 192.168.1.10:8096 comment \"Jellyfin\""
        ));
        assert!(text.contains("iifname \"enp1s0\" udp dport 8096 dnat ip to 192.168.1.10:8096"));
        assert!(text.contains("udp dport 51820 accept"));
        assert!(
            text.contains("iifname \"enp1s0\" tcp dport 22 accept comment \"SSH from outside\"")
        );
        assert!(text.contains("iifname \"br-lan\" oifname \"enp1s0\" ip saddr 192.168.1.80 drop comment \"Camera stays home\""));
        assert!(
            text.contains("iifname { \"br-lan\", \"br-guest\" } oifname \"enp1s0\" jump limit_up")
        );
        assert!(text.contains("iifname \"br-guest\" reject"));
        // Pings are not answered unless asked for.
        assert!(!text.contains("icmp type echo-request accept"));
        // The person's drop rule is checked before open connections are waved through.
        let rule = text.find("Camera stays home").unwrap();
        let chain = text.find("chain forward").unwrap();
        let established = chain + text[chain..].find("ct state established").unwrap();
        assert!(rule < established);
        // Limits come before the person's rules, so a rule that accepts
        // cannot take a device past its limit.
        assert!(text.find("jump limit_up").unwrap() < rule);
        // The catch-all drop is the forward chain's last rule.
        let end = chain + text[chain..].find("\t}").unwrap();
        assert!(text[chain..end]
            .trim_end()
            .ends_with("iifname \"enp1s0\" counter name wan_dropped drop"));
        assert_eq!(text.matches('{').count(), text.matches('}').count());
    }

    #[test]
    fn use_is_counted_per_device_by_hardware_address_and_for_the_whole_line() {
        let text = nftables(&router());
        assert!(text.contains("set acct_up {\n\t\ttype ether_addr\n\t\tsize 4096\n\t\tflags dynamic,timeout\n\t\ttimeout 1d\n\t}"));
        assert!(text.contains(
            "iifname { \"br-lan\" } oifname \"enp1s0\" update @acct_up { ether saddr counter }"
        ));
        // Downloads have a table of their own.
        assert!(!text.contains("acct_down"));
        assert!(text.contains("type filter hook prerouting priority -10; policy accept;\n\t\tiifname \"enp1s0\" counter name line_down\n"));
        assert!(text.contains("type filter hook postrouting priority -10; policy accept;\n\t\toifname \"enp1s0\" counter name line_up\n"));

        let bridge = meter(&router());
        assert!(bridge.starts_with(HEADER));
        assert!(bridge.contains("table bridge beacon_meter\ndelete table bridge beacon_meter\n"));
        assert!(bridge.contains("type filter hook output priority 0; policy accept;"));
        assert!(bridge.contains("meta obrname != { \"br-lan\" } return"));
        assert!(bridge.contains("ether type ip ip saddr != { 192.168.1.0/24 } jump from_outside"));
        assert!(bridge.contains("ether type ip6 ip6 saddr != fe80::/10 jump from_outside"));
        assert!(bridge.contains("update @acct_down { ether daddr counter }"));
        assert_eq!(bridge.matches('{').count(), bridge.matches('}').count());
        // Counting never decides anything: not the meter, and not the
        // counting chains of the main table, in any mode.
        let decides = |text: &str| {
            [
                "drop",
                "reject",
                "limit",
                "accept\n",
                "dnat",
                "snat",
                "masquerade",
                "redirect",
                " set ",
            ]
            .iter()
            .any(|word| text.contains(word))
        };
        assert!(!decides(chain(&bridge, "down")));
        let mut shared = router();
        shared.wan.mode = WanMode::Shared;
        for config in [router(), full(), shared] {
            let text = nftables(&config);
            for name in ["line_in", "line_out", "account"] {
                let body = chain(&text, name);
                assert!(!decides(body), "{name}: {body}");
            }
        }

        // Guests are devices too; without IPv6 there is nothing to count there.
        let mut config = full();
        config.wan.ipv6 = false;
        let text = nftables(&config);
        assert!(text
            .contains("iifname { \"br-lan\", \"br-guest\" } oifname \"enp1s0\" update @acct_up"));
        let bridge = meter(&config);
        assert!(bridge.contains("meta obrname != { \"br-lan\", \"br-guest\" } return"));
        assert!(bridge.contains("ip saddr != { 192.168.1.0/24, 192.168.9.0/24 } jump from_outside"));
        assert!(!bridge.contains("ip6"));
        assert_eq!(all(&config, Path::new("/r")).meter, bridge);
    }

    #[test]
    fn devices_are_held_to_their_speed_by_hardware_address() {
        let mut config = router();
        config.qos.default_limit_mbit = 20;
        config.budget.slow_mbit = 2;
        let rule = config.rule_mut("aa:bb:cc:00:11:33");
        rule.limit_mbit = 8;
        rule.limit_up_mbit = 4;
        config.rule_mut("aa:bb:cc:00:11:44").unlimited = true;
        config.rule_mut("aa:bb:cc:00:11:55").role = DeviceRole::Ap;
        let config = crate::validate::check(config).unwrap();
        let text = nftables(&config);
        let up = chain(&text, "limit_up");
        assert!(up.contains(
            "ether saddr aa:bb:cc:00:11:33 limit rate over 500 kbytes/second burst 125000 bytes drop"
        ));
        // An access point has no house default: its devices would share it.
        assert!(up.contains("ether saddr != { aa:bb:cc:00:11:33, aa:bb:cc:00:11:44, aa:bb:cc:00:11:55 } update @rate_up { ether saddr limit rate over 2500 kbytes/second burst 625000 bytes } drop"));
        assert!(up.contains("ether saddr @slowed update @slow_up { ether saddr limit rate over 250 kbytes/second burst 62500 bytes } drop"));
        assert!(text.contains("set rate_up {\n\t\ttype ether_addr\n\t\tsize 4096\n\t\tflags dynamic,timeout\n\t\ttimeout 1h\n\t}"));
        assert!(text.contains("ether saddr @paused oifname \"enp1s0\" reject"));
        let bridge = meter(&config);
        let down = chain(&bridge, "from_outside");
        assert!(down.contains(
            "ether daddr aa:bb:cc:00:11:33 limit rate over 1000 kbytes/second burst 250000 bytes drop"
        ));
        assert!(down.contains(
            "ether daddr != { aa:bb:cc:00:11:33, aa:bb:cc:00:11:44, aa:bb:cc:00:11:55 } update @rate_down"
        ));
        assert!(down.contains("ether daddr @slowed update @slow_down"));
        // Counted before anything is dropped, and only what was forwarded
        // from the internet is limited: the router's own addresses, the VPN
        // and containers are not.
        assert!(down.find("@acct_down").unwrap() < down.find("drop").unwrap());
        let mark = "meta mark & 0x01000000 == 0 return";
        assert!(down.find(mark).unwrap() < down.find("drop").unwrap());
        assert_eq!(
            chain(&text, "from_internet_mark")
                .lines()
                .nth(2)
                .unwrap()
                .trim(),
            "iifname \"enp1s0\" meta mark set meta mark | 0x01000000"
        );
        assert!(bridge.contains("set slowed {") && bridge.contains("set slow_down {"));
        // Every rule that drops is a policer for one device or a set, and
        // nothing rejects: limits slow, they never cut off.
        for body in [up, down] {
            for line in body.lines().filter(|line| line.contains("drop")) {
                assert!(
                    line.contains("limit rate over") && line.contains("ether "),
                    "{line}"
                );
            }
            assert!(!body.contains("reject") && !body.contains("accept"));
        }
        // Without a default there is no default rule, and with nobody
        // exempt, no exemption list.
        let mut config = router();
        assert!(!nftables(&config).contains("@rate_up {"));
        config.qos.default_limit_mbit = 20;
        assert!(chain(&nftables(&config), "limit_up").contains("\t\tupdate @rate_up { ether saddr"));

        // In a shared subnet, only what heads for the internet is held: the
        // modem's frames to the home network never match.
        let mut config = router();
        config.wan.mode = WanMode::Shared;
        config.wan.ipv6 = false;
        config.lan.address = "10.10.10.254".into();
        config.dhcp.start = "10.10.10.50".into();
        config.dhcp.end = "10.10.10.240".into();
        let text = nftables(&config);
        for set in ["blocked", "paused"] {
            assert!(text.contains(&format!(
                "ether saddr @{set} oifname \"br-lan\" ip daddr != 10.10.10.0/24 reject"
            )));
        }
        assert!(text.contains(
            "iifname { \"br-lan\" } oifname \"br-lan\" ip daddr != 10.10.10.0/24 jump limit_up"
        ));
        assert!(text.contains(
            "iifname \"br-lan\" ip saddr != 10.10.10.0/24 meta mark set meta mark | 0x01000000"
        ));
    }

    #[test]
    fn holds_are_put_in_place_in_both_tables() {
        let held = Enforced {
            paused: vec!["aa:bb:cc:00:11:22".into()],
            slowed: vec!["aa:bb:cc:00:11:33".into(), "aa:bb:cc:00:11:44".into()],
        };
        let (main, meter) = enforced(&held);
        assert_eq!(main, "flush set inet beacon paused\nadd element inet beacon paused { aa:bb:cc:00:11:22 }\nflush set inet beacon slowed\nadd element inet beacon slowed { aa:bb:cc:00:11:33, aa:bb:cc:00:11:44 }\n");
        assert_eq!(meter, "flush set bridge beacon_meter slowed\nadd element bridge beacon_meter slowed { aa:bb:cc:00:11:33, aa:bb:cc:00:11:44 }\n");
        let (main, meter) = enforced(&Enforced::default());
        assert_eq!(
            main,
            "flush set inet beacon paused\nflush set inet beacon slowed\n"
        );
        assert_eq!(meter, "flush set bridge beacon_meter slowed\n");
        assert_eq!(held.held("aa:bb:cc:00:11:22"), Held::Paused);
        assert_eq!(held.held("aa:bb:cc:00:11:44"), Held::Slowed);
        assert_eq!(held.held("aa:bb:cc:00:11:55"), Held::None);
    }

    #[test]
    fn pppoe_moves_the_internet_to_ppp0() {
        let mut config = router();
        config.wan.mode = WanMode::Pppoe;
        config.wan.username = "user@isp".into();
        config.wan.password = "secret".into();
        let text = nftables(&config);
        assert!(text.contains("oifname \"ppp0\" masquerade"));
        assert!(text.contains("maxseg size set rt mtu"));
        let options = pppd(&config);
        assert!(options.contains("\nuser\n\"user@isp\"\n"));
        assert!(options.contains("\nmtu\n1492\n"));
        config.wan.password = "a\\b c".into();
        assert!(pppd(&config).contains("\npassword\n\"a\\\\b c\"\n"));
        let units = networkd(&config);
        assert!(units[0].1.contains("LinkLocalAddressing=no") && !units[0].1.contains("DHCP="));
    }

    #[test]
    fn neither_guests_nor_the_internet_reach_what_docker_publishes() {
        let mut config = full();
        config.firewall.forwards.clear();
        let text = nftables(&config);
        // Nothing says that anything translated is let in.
        assert!(!text.contains("ct status dnat accept"));
        config.firewall.forwards.push(Forward {
            id: 1,
            name: "Web".into(),
            proto: Proto::Tcp,
            port: 8080,
            to: "192.168.9.20".into(),
            to_port: 80,
            enabled: true,
        });
        let text = nftables(&config);
        // Only the user's own forward, from the internet side.
        assert_eq!(text.matches("ct status dnat accept").count(), 1);
        assert!(text.contains(
            "iifname \"enp1s0\" ip daddr 192.168.9.20 tcp dport 80 ct status dnat accept"
        ));
        // It comes before the internet side is dropped, and the home
        // network is still let through.
        let forward = &text[text.find("chain forward").unwrap()..];
        let accepted = forward.find("ct status dnat accept").unwrap();
        assert!(accepted < forward.find("iifname \"enp1s0\" counter name wan_dropped drop").unwrap());
        assert!(forward.contains("iifname \"br-lan\" accept"));
    }

    #[test]
    fn a_long_name_fits_in_a_comment() {
        let mut config = full();
        config.firewall.rules[0].name = "\u{1f600}".repeat(60);
        let text = nftables(&config);
        assert!(text.contains(&format!("comment \"{}\"", "\u{1f600}".repeat(30))));
        assert_eq!(comment("Jellyfin"), "Jellyfin");
    }

    #[test]
    fn blocking_holds_over_ipv6_and_allowed_names_get_through() {
        let mut config = full();
        config.wan.ipv6 = true;
        let units = networkd(&config);
        let lan = &units.iter().find(|(n, _)| n == "10-beacon-lan.network").unwrap().1;
        assert!(lan.contains("[IPv6SendRA]\nEmitDNS=no"));
        config.dns.deny = vec!["example.com".into(), "both.example".into()];
        config.dns.allow = vec!["ok.example.com".into(), "both.example".into()];
        let text = dnsmasq(&config, Path::new("/run/beacon"), false);
        assert!(text.contains("\nserver=/ok.example.com/#\n"));
        assert!(!text.contains("server=/both.example/"));
    }

    #[test]
    fn guests_never_get_the_routers_own_address() {
        let pool = |addr: [u8; 4]| guest_pool(Net::new(addr.into(), 24));
        assert_eq!(pool([192, 168, 9, 1]).0, "192.168.9.100");
        assert_eq!(pool([192, 168, 9, 150]), ("192.168.9.2".into(), "192.168.9.99".into()));
    }

    #[test]
    fn networkd_units_cover_every_interface() {
        let units = networkd(&full());
        let names: Vec<&str> = units.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "10-beacon-wan.network",
                "10-beacon-lan.netdev",
                "10-beacon-lan.network",
                "10-beacon-port-enp2s0.network",
                "10-beacon-port-enp3s0.network",
                "10-beacon-guest.netdev",
                "10-beacon-guest.network",
                "10-beacon-vpn.netdev",
                "10-beacon-vpn.network",
            ]
        );
        let text = |name: &str| &units.iter().find(|(n, _)| n == name).unwrap().1;
        assert!(text("10-beacon-wan.network").contains("DHCP=yes"));
        let lan = text("10-beacon-lan.network");
        assert!(lan.contains("Address=192.168.1.1/24") && lan.contains("DHCPPrefixDelegation=yes"));
        // A route through a home device belongs to the home side.
        assert!(lan.contains("Destination=10.20.0.0/16\nGateway=192.168.1.2"));
        assert!(text("10-beacon-port-enp3s0.network").contains("Bridge=br-lan"));
        let vpn = text("10-beacon-vpn.netdev");
        assert!(vpn.contains("ListenPort=51820") && vpn.contains("AllowedIPs=10.8.0.2/32"));
        assert!(secret_file("10-beacon-vpn.netdev") && !secret_file("10-beacon-lan.netdev"));
    }

    #[test]
    fn dnsmasq_hands_out_addresses_and_blocks() {
        let text = dnsmasq(&full(), Path::new("/var/lib/beacon/run"), false);
        assert!(text
            .contains("interface=br-lan\ninterface=br-guest\ninterface=wg0\nexcept-interface=lo"));
        assert!(text.contains("server=9.9.9.9\nserver=1.1.1.1"));
        assert!(text.contains("dhcp-range=set:home,192.168.1.50,192.168.1.250,255.255.255.0,12h"));
        assert!(text.contains("dhcp-option=tag:home,option:router,192.168.1.1"));
        assert!(text.contains("dhcp-host=aa:bb:cc:00:11:33,192.168.1.42"));
        assert!(text.contains("dhcp-range=set:guest,192.168.9.100,192.168.9.200,255.255.255.0,2h"));
        assert!(text.contains("address=/ads.example/#"));
        assert!(text.contains("conf-file=/var/lib/beacon/run/blocklist.conf"));
        assert!(text.contains("dhcp-leasefile=/var/lib/beacon/run/leases"));
        // With blocking off there is no blocklist to include.
        assert!(!dnsmasq(&router(), Path::new("/r"), false).contains("conf-file="));
    }

    #[test]
    fn dnsmasq_reserves_one_address_for_all_of_a_devices_addresses() {
        // What `Registry::expand` makes of a phone that used two addresses.
        let mut config = full();
        let mut other = config.rule_for("aa:bb:cc:00:11:33").unwrap().clone();
        other.mac = "a6:00:00:00:00:01".into();
        config.devices.push(other);
        let text = dnsmasq(&config, Path::new("/r"), false);
        assert!(text.contains("dhcp-host=aa:bb:cc:00:11:33,a6:00:00:00:00:01,192.168.1.42\n"));
        assert_eq!(text.matches("dhcp-host=").count(), 1);
    }

    #[test]
    fn a_wildcard_record_answers_for_every_name_under_it() {
        let mut config = router();
        let record = |name: &str| beacon_proto::net::Record {
            name: name.into(),
            ip: "192.168.1.9".into(),
        };
        config.dns.records = vec![record("nas.lan"), record("*.box")];
        let text = dnsmasq(&config, Path::new("/r"), false);
        assert!(text.contains("host-record=nas.lan,192.168.1.9\n"));
        assert!(text.contains("address=/box/192.168.1.9\n"));
        assert!(!text.contains("*"));
    }

    #[test]
    fn hostapd_matches_band_width_and_security() {
        let text = hostapd(&full());
        assert!(text.starts_with(HEADER));
        assert!(text.contains("interface=wlan0\nbridge=br-lan"));
        assert!(text.contains("hw_mode=a\nchannel=36"));
        assert!(text.contains("ht_capab=[HT40+]"));
        assert!(text.contains("vht_oper_centr_freq_seg0_idx=42"));
        assert!(text.contains("wpa_key_mgmt=WPA-PSK SAE") && text.contains("ieee80211w=1"));
        assert!(text.contains("bss=wl-guest\nbridge=br-guest\nssid=Guests"));
        assert!(text.contains("ap_isolate=1"));

        let mut config = full();
        config.wifi.guest.enabled = false;
        config.wifi.band = Band::G2;
        config.wifi.channel = 11;
        config.wifi.width = 40;
        config.wifi.security = WifiSecurity::Wpa3;
        let text = hostapd(&config);
        assert!(text.contains("hw_mode=g\nchannel=11") && text.contains("[HT40-]"));
        assert!(!text.contains("ieee80211ac") && !text.contains("bss="));
        assert!(text.contains("wpa_key_mgmt=SAE\n") && text.contains("ieee80211w=2"));
        assert_eq!(centre_80(157), 155);
    }

    #[test]
    fn fair_sharing_shapes_both_directions() {
        let on = tc(&full());
        assert_eq!(
            on[0].join(" "),
            "qdisc replace dev enp1s0 root cake bandwidth 19000kbit nat"
        );
        assert_eq!(
            on[1].join(" "),
            "qdisc replace dev br-lan root cake bandwidth 95000kbit"
        );
        assert_eq!(tc(&router())[0].join(" "), "qdisc del dev enp1s0 root");
        assert_eq!(tc(&router())[1].join(" "), "qdisc del dev br-lan root");
        let mut slow = full();
        slow.wan.mode = WanMode::Pppoe;
        slow.qos.up_mbit = 2.8;
        assert_eq!(
            tc(&slow)[0].join(" "),
            "qdisc replace dev ppp0 root cake bandwidth 2660kbit nat"
        );
    }

    /// The house whose modem shares its subnet, with its line's real speeds.
    fn shared() -> Config {
        let mut config = router();
        config.wan.mode = WanMode::Shared;
        config.wan.iface = "eno1".into();
        config.wan.ipv6 = false;
        config.wan.gateway = "10.10.10.1".into();
        config.lan.address = "10.10.10.254".into();
        config.dhcp.start = "10.10.10.50".into();
        config.dhcp.end = "10.10.10.240".into();
        config.qos.enabled = true;
        config.qos.down_mbit = 21.0;
        config.qos.up_mbit = 2.8;
        crate::validate::check(config).unwrap()
    }

    fn joined(config: &Config) -> Vec<String> {
        tc(config).iter().map(|line| line.join(" ")).collect()
    }

    #[test]
    fn in_a_shared_subnet_each_direction_has_a_queue_of_its_own() {
        assert_eq!(
            joined(&shared()),
            [
                "qdisc add dev beacon-down root handle bea: cake bandwidth 17850kbit besteffort dual-dsthost nat overhead 44 ingress",
                "qdisc add dev eno1 root handle bea: prio bands 2 priomap 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1",
                "qdisc add dev eno1 parent bea:2 fq_codel",
                "qdisc add dev eno1 parent bea:1 cake bandwidth 2380kbit besteffort dual-srchost nat overhead 44",
                "qdisc add dev eno1 ingress_block 3050 ingress",
                "filter add dev eno1 parent bea: protocol ip pref 1 flower dst_ip 10.10.10.0/24 classid bea:2",
                "filter add dev eno1 parent bea: protocol ip pref 2 flower dst_ip 169.254.0.0/16 classid bea:2",
                "filter add dev eno1 parent bea: protocol ip pref 3 flower dst_ip 224.0.0.0/3 classid bea:2",
                "filter add dev eno1 parent bea: protocol ip pref 4 flower classid bea:1",
                "filter add block 3050 protocol ip pref 1 flower src_ip 10.10.10.0/24 action pass",
                "filter add block 3050 protocol ip pref 2 flower src_ip 169.254.0.0/16 action pass",
                "filter add block 3050 protocol ip pref 3 flower dst_ip 224.0.0.0/3 action pass",
                "filter add block 3050 protocol ip pref 4 flower action mirred egress redirect dev beacon-down",
            ]
        );
    }

    #[test]
    fn in_a_shared_subnet_the_home_bridge_is_never_shaped() {
        let mut config = shared();
        assert!(!joined(&config).iter().any(|line| line.contains(LAN_BRIDGE)));
        config.qos.enabled = false;
        assert!(tc(&config).is_empty());
        assert!(all(&config, Path::new("/r")).tc.is_empty());
    }

    #[test]
    fn a_network_behind_a_device_at_home_is_not_the_internet() {
        let mut config = shared();
        let route = |id, dest: &str, via: &str, enabled| Route {
            id,
            dest: dest.into(),
            via: via.into(),
            enabled,
        };
        config.routes = vec![
            route(1, "10.20.0.0/16", "10.10.10.2", true),
            route(2, "10.30.0.0/16", "10.10.10.2", false),
            // Through the modem: that is its line's.
            route(3, "10.40.0.0/16", "10.10.10.1", true),
        ];
        let text = joined(&config).join("\n");
        assert!(text.contains("pref 3 flower dst_ip 10.20.0.0/16 classid bea:2"));
        assert!(text.contains("pref 3 flower src_ip 10.20.0.0/16 action pass"));
        assert!(!text.contains("10.30.") && !text.contains("10.40."));
    }

    #[test]
    fn speeds_take_decimals_and_settings_from_before_still_load() {
        let rates = |config: &Config| -> Vec<String> {
            let words = tc(config).concat();
            let after = words.iter().skip_while(|word| *word != "bandwidth");
            after
                .filter(|word| word.ends_with("kbit"))
                .cloned()
                .collect()
        };
        let mut config = shared();
        config.qos.down_mbit = 0.5;
        config.qos.up_mbit = 0.128;
        assert_eq!(rates(&config), ["425kbit", "109kbit"]);
        // As every Beacon until now has written them.
        let old = r#"{"wan":{"iface":"eno1","mode":"shared","gateway":"10.10.10.1","ipv6":false},
            "lan":{"ifaces":["enp1s0"],"address":"10.10.10.254"},"dhcp":{"start":"10.10.10.50","end":"10.10.10.240"},
            "qos":{"enabled":true,"down_mbit":21,"up_mbit":3,"default_limit_mbit":0}}"#;
        let old = crate::validate::check(serde_json::from_str(old).unwrap()).unwrap();
        assert_eq!((old.qos.down_mbit, old.qos.up_mbit), (21.0, 3.0));
        assert_eq!(rates(&old), ["17850kbit", "2550kbit"]);
        // Whole numbers are written the way it can read them, too.
        let text = serde_json::to_string(&old.qos).unwrap();
        assert!(text.contains(r#""down_mbit":21,"up_mbit":3,"#), "{text}");
        config.qos.up_mbit = 2.8;
        assert!(serde_json::to_string(&config.qos)
            .unwrap()
            .contains(r#""up_mbit":2.8,"#));
    }

    #[test]
    fn docker_gets_a_chain_of_our_own() {
        let text = docker(&full());
        assert!(text.contains("flush chain ip filter BEACON"));
        assert!(text.contains("iifname { \"br-lan\", \"br-guest\", \"wg0\" } accept"));
    }

    #[test]
    fn shared_subnet_joins_both_ports_without_dhcp_on_the_modem_link() {
        let mut config = router();
        config.wan.mode = WanMode::Shared;
        config.wan.ipv6 = false;
        config.wan.gateway = "10.10.10.1".into();
        config.lan.address = "10.10.10.254".into();
        config.dhcp.start = "10.10.10.50".into();
        config.dhcp.end = "10.10.10.240".into();
        let files = networkd(&config);
        let text = |name: &str| &files.iter().find(|(n, _)| n == name).unwrap().1;
        assert!(text("10-beacon-wan.network").contains("Bridge=br-lan"));
        assert!(!text("10-beacon-wan.network").contains("DHCP="));
        let lan = text("10-beacon-lan.network");
        assert!(lan.contains("Address=10.10.10.254/24"));
        assert!(lan.contains("Gateway=10.10.10.1"));
        let dns = dnsmasq(&config, Path::new("/r"), false);
        assert!(dns.contains("dhcp-range=set:home,10.10.10.50,10.10.10.240"));
        assert!(dns.contains("option:router,10.10.10.254"));
        let nft = nftables(&config);
        assert!(!nft.contains("iifname \"br-lan\" jump from_internet"));
        assert!(nft.contains("oifname \"br-lan\" masquerade"));
        // One bridge carries both sides: the home subnet tells them apart.
        assert!(nft.contains("iifname \"br-lan\" ip saddr != 10.10.10.0/24 counter name line_down"));
        assert!(nft.contains("oifname \"br-lan\" ip daddr != 10.10.10.0/24 counter name line_up"));
        assert!(nft.contains(
            "iifname { \"br-lan\" } oifname \"br-lan\" ip daddr != 10.10.10.0/24 update @acct_up { ether saddr counter }"
        ));
        let bridge = meter(&config);
        assert!(bridge.contains("ether type ip ip saddr != { 10.10.10.0/24 } jump from_outside"));
        config.wan.ipv6 = true;
        assert!(!meter(&config).contains("ip6"));
        assert!(bridge_nat(&router(), "52:78:c1:5b:23:96").is_empty());
        let br = bridge_nat(&config, "52:78:c1:5b:23:96");
        assert!(br.contains("table bridge beacon"));
        assert!(br.contains("iifname \"enp1s0\" ether saddr 52:78:c1:5b:23:96 drop"));
        assert!(br.contains("oifname \"enp1s0\" ether saddr set 52:78:c1:5b:23:96"));
        assert!(br.contains("ip saddr != { 0.0.0.0, 10.10.10.254 }"));
        assert_eq!(br.matches('{').count(), br.matches('}').count());
    }

    /// A router that sends everything through a server.
    #[test]
    fn disguises_only_the_start_of_what_the_home_sends() {
        let mut config = full();
        assert!(!nftables(&config).contains("disguise") && !nftables(&config).contains("queue"));
        config.disguise.enabled = true;
        let text = nftables(&config);
        let mark = "iifname { \"br-lan\", \"br-guest\", \"wg-home\" } oifname \"enp1s0\" tcp dport 443 meta mark set";
        let mark = mark.replace("br-guest", GUEST_BRIDGE).replace("wg-home", VPN_IFACE);
        assert!(chain(&text, "disguise_mark").contains(&mark), "{text}");
        let queue = chain(&text, "disguise");
        assert!(queue.contains("ct original packets 1-10 queue num 3050 bypass"));
        assert!(chain(&text, "disguised").contains("meta mark 0x4000000 notrack"));
        assert!(chain(&text, "forward").contains("udp dport 443 reject"));
        config.disguise.no_quic = false;
        assert!(!nftables(&config).contains("udp dport 443"));
        // What goes to the remote server is not touched.
        config.tunnel.enabled = true;
        assert!(!chain(&nftables(&config), "disguise_mark").contains(TUNNEL_IFACE));
        // A shared subnet's own traffic is not the internet's.
        config = router();
        config.wan.mode = WanMode::Shared;
        config.disguise.enabled = true;
        assert!(chain(&nftables(&config), "disguise_mark").contains("oifname \"br-lan\" ip daddr != 192.168.1.0/24"));
    }

    fn tunnelled() -> Config {
        let mut config = router();
        config.tunnel.enabled = true;
        config
    }

    #[test]
    fn without_a_remote_server_nothing_is_marked() {
        let text = nftables(&router());
        assert!(!text.contains(tunnel::MARK) && !text.contains(TUNNEL_IFACE));
        assert_eq!(all(&router(), Path::new("/r")).tunnel, None);
    }

    #[test]
    fn what_goes_to_the_remote_server_cannot_leave_another_way() {
        let mut config = tunnelled();
        config.vpn.enabled = true;
        config.routes = vec![Route {
            id: 1,
            dest: "10.20.0.0/16".into(),
            via: "192.168.1.2".into(),
            enabled: true,
        }];
        let text = nftables(&config);
        assert!(text.contains("iifname \"br-lan\" meta mark set 0xbea"));
        assert!(text.contains("iifname \"wg0\" meta mark set 0xbea"));
        assert!(text.contains("ip daddr 10.20.0.0/16 return"));
        // Before anything is accepted, open connections included.
        let refuse = text
            .find("\t\tmeta mark 0xbea oifname \"enp1s0\" reject")
            .unwrap();
        let forward = text.find("chain forward").unwrap();
        let accept = forward + text[forward..].find("accept\n\t\tct state invalid").unwrap();
        assert!(forward < refuse && refuse < accept);

        config.tunnel.fallback = Fallback::Direct;
        let text = nftables(&config);
        assert!(!text.contains("\t\tmeta mark 0xbea oifname"));
        assert!(text.contains("meta nfproto ipv6 meta mark 0xbea oifname \"enp1s0\" reject"));
    }

    #[test]
    fn only_chosen_devices_are_marked_when_asked() {
        let mut config = tunnelled();
        config.tunnel.who = TunnelUse::Chosen;
        assert!(nftables(&config).contains("set tunnelled {\n\t\ttype ether_addr\n\t}"));
        config.rule_mut("aa:bb:cc:dd:ee:ff").tunnel = true;
        let text = nftables(&config);
        assert!(text.contains("elements = { aa:bb:cc:dd:ee:ff }"));
        assert!(text.contains("iifname \"br-lan\" ether saddr @tunnelled meta mark set 0xbea"));
        assert!(!text.contains("iifname \"br-lan\" meta mark set"));
    }

    #[test]
    fn rules_about_the_internet_hold_for_the_remote_server_too() {
        let mut config = tunnelled();
        config.firewall.rules = vec![Rule {
            id: 1,
            name: "Camera stays home".into(),
            action: Action::Drop,
            from: Zone::Home,
            to: Zone::Internet,
            source: "192.168.1.80".into(),
            enabled: true,
            ..Rule::default()
        }];
        let text = nftables(&config);
        let both = "{ \"enp1s0\", \"beacon-tun\" }";
        for line in [
            "ether saddr @blocked oifname \"beacon-tun\" reject".to_owned(),
            "ether saddr @paused oifname \"beacon-tun\" reject".to_owned(),
            "iifname { \"br-lan\" } oifname \"beacon-tun\" jump limit_up".to_owned(),
            "iifname \"beacon-tun\" meta mark set meta mark | 0x01000000".to_owned(),
            format!("iifname \"br-lan\" oifname {both} ip saddr 192.168.1.80 drop"),
            format!("iifname {both} jump from_internet"),
            format!("iifname {both} counter name wan_dropped drop"),
        ] {
            assert!(text.contains(&line), "{line}");
        }
    }

    #[test]
    fn in_a_shared_subnet_only_the_homes_own_traffic_goes_to_the_remote_server() {
        let mut config = tunnelled();
        config.wan.mode = WanMode::Shared;
        config.wan.ipv6 = false;
        config.wan.gateway = "192.168.1.254".into();
        config.vpn.enabled = true;
        let text = nftables(&config);
        // The modem's side comes in on the same bridge, port forwards too.
        assert!(text.contains("iifname \"br-lan\" ip saddr 192.168.1.0/24 meta mark set 0xbea"));
        // What the VPN sends to a device at home leaves by that bridge.
        assert!(text.contains(
            "\t\tmeta mark 0xbea oifname \"br-lan\" ip daddr != 192.168.1.0/24 reject"
        ));
        assert!(text.contains("iifname \"beacon-tun\" jump from_internet"));
        assert!(!text.contains("\"br-lan\" jump from_internet"));
        config.tunnel.fallback = Fallback::Direct;
        assert!(!nftables(&config).contains("meta mark 0xbea oifname"));
    }

    #[test]
    fn names_are_looked_up_through_the_server_when_asked() {
        let far = dnsmasq(&tunnelled(), Path::new("/r"), true);
        assert!(far.contains("server=127.0.0.1#5383\n") && !far.contains("server=9.9.9.9"));
        let all = all(&tunnelled(), Path::new("/r"));
        assert_eq!(all.dnsmasq, far);
        assert!(all.tunnel.unwrap().contains(TUNNEL_IFACE));
    }
}
