//! Checks a configuration before it is accepted as a draft, and says in
//! words how two configurations differ.
//!
//! Everything that later ends up in a system file passes through here, so
//! the renderers can interpolate values without escaping them.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr};

use beacon_proto::net::{
    Band, Budget, BudgetAction, Config, DeviceRule, Disguise, DisguiseMethod, Fallback, Proto, ProviderKind, Tunnel,
    TunnelKind, TunnelUse, WanMode, Zone,
};

/// An IPv4 network: address and prefix length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Net {
    pub addr: Ipv4Addr,
    pub prefix: u8,
}

impl Net {
    pub fn new(addr: Ipv4Addr, prefix: u8) -> Net {
        Net { addr, prefix }
    }

    pub fn parse(text: &str) -> Option<Net> {
        let (addr, prefix) = text.split_once('/')?;
        let prefix: u8 = prefix.parse().ok()?;
        (prefix <= 32).then_some(Net {
            addr: addr.parse().ok()?,
            prefix,
        })
    }

    fn mask_bits(self) -> u32 {
        if self.prefix == 0 {
            0
        } else {
            u32::MAX << (32 - self.prefix)
        }
    }

    pub fn mask(self) -> Ipv4Addr {
        Ipv4Addr::from(self.mask_bits())
    }

    /// The network's first address, as in `192.168.1.0`.
    pub fn base(self) -> Ipv4Addr {
        Ipv4Addr::from(u32::from(self.addr) & self.mask_bits())
    }

    pub fn contains(self, ip: Ipv4Addr) -> bool {
        u32::from(ip) & self.mask_bits() == u32::from(self.base())
    }

    pub fn overlaps(self, other: Net) -> bool {
        self.contains(other.base()) || other.contains(self.base())
    }

    /// `192.168.1.0/24`.
    pub fn cidr(self) -> String {
        format!("{}/{}", self.base(), self.prefix)
    }
}

/// The home network, from a configuration that has passed [`check`].
pub fn lan_net(config: &Config) -> Net {
    Net::new(
        config
            .lan
            .address
            .parse()
            .unwrap_or(Ipv4Addr::new(192, 168, 1, 1)),
        config.lan.prefix,
    )
}

pub fn guest_net(config: &Config) -> Net {
    Net::new(
        config
            .wifi
            .guest
            .address
            .parse()
            .unwrap_or(Ipv4Addr::new(192, 168, 9, 1)),
        24,
    )
}

pub fn vpn_net(config: &Config) -> Net {
    Net::new(
        config
            .vpn
            .address
            .parse()
            .unwrap_or(Ipv4Addr::new(10, 8, 0, 1)),
        24,
    )
}

fn ipv4(text: &str, what: &str) -> Result<Ipv4Addr, String> {
    text.parse()
        .map_err(|_| format!("{what}: \"{text}\" is not an address like 192.168.1.1."))
}

/// An interface name the kernel would accept, and safe inside any file.
pub fn iface_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 15
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && name != "."
        && name != ".."
}

/// Lower-case `aa:bb:cc:dd:ee:ff`, or `None`.
pub fn mac_norm(text: &str) -> Option<String> {
    let text = text.trim().to_ascii_lowercase().replace('-', ":");
    let parts: Vec<&str> = text.split(':').collect();
    let ok = parts.len() == 6
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()));
    ok.then_some(text)
}

/// A DNS name: letters, digits and hyphens in dot-separated labels.
pub fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
}

/// Free text shown in the page and written into comments: one line, no
/// quotes or control characters.
fn label_ok(text: &str) -> bool {
    !text.trim().is_empty()
        && text.chars().count() <= 60
        && !text
            .chars()
            .any(|c| c.is_control() || matches!(c, '"' | '\\' | '\n'))
}

fn clock_ok(text: &str) -> bool {
    clock_minutes(text).is_some()
}

/// Minutes after midnight for `HH:MM`.
pub fn clock_minutes(text: &str) -> Option<u32> {
    let (h, m) = text.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// An address or an `a.b.c.d/nn` network.
fn target_ok(text: &str) -> bool {
    text.parse::<Ipv4Addr>().is_ok() || Net::parse(text).is_some()
}

/// A WireGuard key: 32 bytes in base64.
pub fn key_ok(text: &str) -> bool {
    text.len() == 44
        && text.ends_with('=')
        && text[..43]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/')
}

pub fn url_ok(text: &str) -> bool {
    (text.starts_with("https://") || text.starts_with("http://"))
        && text.len() > 10
        && !text.chars().any(|c| c.is_whitespace() || c.is_control())
}

pub const CHANNELS_2G: [u16; 13] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13];
/// The 5 GHz channels that need no radar detection.
pub const CHANNELS_5G: [u16; 8] = [36, 40, 44, 48, 149, 153, 157, 161];

/// The fastest a speed limit may be, in Mb/s: beyond it, it is no limit.
const MAX_MBIT: u32 = 10_000;
/// The slowest line fair sharing takes, in Mb/s.
const MIN_LINE_MBIT: f64 = 0.1;

/// Checks `config` and returns it tidied (trimmed, hardware addresses in
/// lower case, empty device rules dropped), or the first problem found.
pub fn check(mut config: Config) -> Result<Config, String> {
    // ---- Internet ----
    let wan = &mut config.wan;
    wan.iface = wan.iface.trim().to_owned();
    if !wan.iface.is_empty() && !iface_ok(&wan.iface) {
        return Err(format!(
            "Internet: \"{}\" is not a network port name.",
            wan.iface
        ));
    }
    if !(576..=9000).contains(&wan.mtu) {
        return Err("Internet: packet size must be between 576 and 9000.".into());
    }
    wan.mac = wan.mac.trim().to_owned();
    if !wan.mac.is_empty() {
        wan.mac = mac_norm(&wan.mac)
            .ok_or("Internet: the hardware address must look like d4:5d:64:1a:90:02.")?;
    }
    match wan.mode {
        WanMode::Dhcp | WanMode::Shared => {}
        WanMode::Static => {
            let net = Net::parse(wan.address.trim())
                .ok_or("Internet: a fixed address needs its size too, like 203.0.113.7/24.")?;
            let gateway = ipv4(wan.gateway.trim(), "Internet gateway")?;
            if !net.contains(gateway) {
                return Err("Internet: the gateway is not inside the address's network.".into());
            }
            wan.address = wan.address.trim().to_owned();
            wan.gateway = gateway.to_string();
        }
        WanMode::Pppoe => {
            let bad = |s: &str| s.is_empty() || s.chars().any(|c| c.is_control() || c == '"');
            if bad(&wan.username) || bad(&wan.password) {
                return Err(
                    "Internet: PPPoE needs the user name and password from your provider.".into(),
                );
            }
        }
    }

    // ---- Home network ----
    let lan_addr = ipv4(config.lan.address.trim(), "Router address")?;
    config.lan.address = lan_addr.to_string();
    if !(16..=30).contains(&config.lan.prefix) {
        return Err("Home network: the size must be between /16 and /30.".into());
    }
    if !lan_addr.is_private() {
        return Err("Home network: use a private address, such as 192.168.1.1 or 10.0.0.1.".into());
    }
    let lan = lan_net(&config);
    if lan_addr == lan.base() {
        return Err("Home network: the router cannot take the network's first address.".into());
    }
    if config.wan.mode == WanMode::Shared {
        let gateway = ipv4(config.wan.gateway.trim(), "Modem address")?;
        if !lan.contains(gateway)
            || gateway == lan.addr
            || gateway == lan.base()
            || u32::from(gateway) == (u32::from(lan.base()) | !u32::from(lan.mask()))
        {
            return Err(
                "Shared subnet: the modem needs its own usable address inside the home network."
                    .into(),
            );
        }
        config.wan.gateway = gateway.to_string();
        if config.wan.ipv6 {
            return Err("Shared subnet uses IPv4. Turn IPv6 off for this connection type.".into());
        }
    }
    config.lan.domain = config
        .lan
        .domain
        .trim()
        .trim_matches('.')
        .to_ascii_lowercase();
    if !name_ok(&config.lan.domain) {
        return Err(
            "Home network: the local name ending may hold letters, digits and hyphens.".into(),
        );
    }
    let mut ports = HashSet::new();
    for port in &config.lan.ifaces {
        if !iface_ok(port) {
            return Err(format!(
                "Home network: \"{port}\" is not a network port name."
            ));
        }
        if *port == config.wan.iface {
            return Err(format!(
                "{port} cannot be both the internet port and a home port."
            ));
        }
        if !ports.insert(port.as_str()) {
            return Err(format!("Home network: {port} is listed twice."));
        }
    }

    // ---- Addresses ----
    if config.dhcp.enabled {
        let start = ipv4(config.dhcp.start.trim(), "First address to hand out")?;
        let end = ipv4(config.dhcp.end.trim(), "Last address to hand out")?;
        if !lan.contains(start) || !lan.contains(end) {
            return Err(format!(
                "The addresses to hand out must be inside {}.",
                lan.cidr()
            ));
        }
        if u32::from(start) > u32::from(end) {
            return Err("The first address to hand out is after the last.".into());
        }
        if (u32::from(start)..=u32::from(end)).contains(&u32::from(lan_addr)) {
            return Err("The addresses to hand out include the router's own.".into());
        }
        if config.wan.mode == WanMode::Shared {
            let gateway = ipv4(&config.wan.gateway, "Modem address")?;
            if (u32::from(start)..=u32::from(end)).contains(&u32::from(gateway)) {
                return Err("The addresses to hand out include the modem's own.".into());
            }
        }
        if !(1..=24 * 30).contains(&config.dhcp.lease_hours) {
            return Err("Addresses can be kept for 1 hour to 30 days.".into());
        }
        config.dhcp.start = start.to_string();
        config.dhcp.end = end.to_string();
    }

    // ---- DNS ----
    let dns = &mut config.dns;
    dns.upstream = dns
        .upstream
        .iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    if dns.upstream.is_empty() {
        return Err("DNS: name at least one server to look names up at.".into());
    }
    for server in &dns.upstream {
        if server.parse::<IpAddr>().is_err() {
            return Err(format!("DNS: \"{server}\" is not an address like 9.9.9.9."));
        }
    }
    for list in &dns.lists {
        if !url_ok(list) {
            return Err(format!(
                "DNS: \"{list}\" is not a web address of a blocklist."
            ));
        }
    }
    for names in [&mut dns.allow, &mut dns.deny] {
        *names = names
            .iter()
            .map(|n| n.trim().trim_matches('.').to_ascii_lowercase())
            .filter(|n| !n.is_empty())
            .collect();
        if let Some(bad) = names.iter().find(|n| !name_ok(n)) {
            return Err(format!("DNS: \"{bad}\" is not a name like example.com."));
        }
    }
    for record in &mut dns.records {
        record.name = record.name.trim().trim_matches('.').to_ascii_lowercase();
        // `*.home` answers for every name under `home`, and `home` itself.
        let plain = record.name.strip_prefix("*.").unwrap_or(&record.name);
        if !name_ok(plain) {
            return Err(format!(
                "DNS: \"{}\" is not a name like nas.lan or *.nas.lan.",
                record.name
            ));
        }
        record.ip = ipv4(record.ip.trim(), &format!("Address for {}", record.name))?.to_string();
    }

    // ---- Wi-Fi ----
    let wifi = &mut config.wifi;
    wifi.iface = wifi.iface.trim().to_owned();
    wifi.country = wifi.country.trim().to_ascii_uppercase();
    if wifi.enabled {
        if !iface_ok(&wifi.iface) {
            return Err("Wi-Fi: choose the wireless card to use.".into());
        }
        if wifi.iface == config.wan.iface || config.lan.ifaces.contains(&wifi.iface) {
            return Err(format!(
                "Wi-Fi: {} is already used as a wired port.",
                wifi.iface
            ));
        }
        check_ssid(&wifi.ssid, "Wi-Fi")?;
        check_passphrase(&wifi.password, "Wi-Fi")?;
        if wifi.country.len() != 2 || !wifi.country.chars().all(|c| c.is_ascii_uppercase()) {
            return Err("Wi-Fi: give your country as two letters, such as DE or US. The radio needs it to stay on legal channels.".into());
        }
        let (channels, widths): (&[u16], &[u16]) = match wifi.band {
            Band::G2 => (&CHANNELS_2G, &[20, 40]),
            Band::G5 => (&CHANNELS_5G, &[20, 40, 80]),
        };
        if !channels.contains(&wifi.channel) {
            return Err(format!(
                "Wi-Fi: channel {} is not available on this band.",
                wifi.channel
            ));
        }
        if !widths.contains(&wifi.width) {
            return Err(format!(
                "Wi-Fi: {} MHz is not available on this band.",
                wifi.width
            ));
        }
    }
    if wifi.guest.enabled {
        if !wifi.enabled {
            return Err("Guest Wi-Fi needs the main Wi-Fi switched on.".into());
        }
        check_ssid(&wifi.guest.ssid, "Guest Wi-Fi")?;
        check_passphrase(&wifi.guest.password, "Guest Wi-Fi")?;
        if wifi.guest.ssid == wifi.ssid {
            return Err("Guest Wi-Fi needs a different name from the main one.".into());
        }
        let address = ipv4(wifi.guest.address.trim(), "Guest network address")?;
        wifi.guest.address = address.to_string();
    }
    if config.wifi.guest.enabled && guest_net(&config).overlaps(lan) {
        return Err(
            "The guest network overlaps the home network. Give it a different range.".into(),
        );
    }

    // ---- Firewall ----
    let mut taken = HashSet::new();
    for forward in &mut config.firewall.forwards {
        forward.name = forward.name.trim().to_owned();
        if !label_ok(&forward.name) {
            return Err("Port forward: give it a short name without quotes.".into());
        }
        if forward.port == 0 || forward.to_port == 0 {
            return Err(format!("{}: ports go from 1 to 65535.", forward.name));
        }
        let to = ipv4(forward.to.trim(), &forward.name)?;
        if !lan.contains(to) || to == lan_addr {
            return Err(format!(
                "{}: {to} is not a device on the home network.",
                forward.name
            ));
        }
        forward.to = to.to_string();
        if forward.enabled {
            for proto in protos(forward.proto) {
                if !taken.insert((*proto == Proto::Tcp, forward.port)) {
                    return Err(format!(
                        "{}: internet port {} is already forwarded.",
                        forward.name, forward.port
                    ));
                }
            }
        }
    }
    for rule in &mut config.firewall.rules {
        rule.name = rule.name.trim().to_owned();
        if !label_ok(&rule.name) {
            return Err("Firewall rule: give it a short name without quotes.".into());
        }
        rule.source = rule.source.trim().to_owned();
        rule.dest = rule.dest.trim().to_owned();
        for (text, what) in [(&rule.source, "from"), (&rule.dest, "to")] {
            if !text.is_empty() && !target_ok(text) {
                return Err(format!(
                    "{}: \"{text}\" ({what}) is not an address or a network like 192.168.1.0/24.",
                    rule.name
                ));
            }
        }
        if rule.port != 0 && rule.proto.is_none() {
            return Err(format!("{}: a port needs TCP or UDP chosen.", rule.name));
        }
        if rule.from == rule.to {
            return Err(format!("{}: from and to are the same zone.", rule.name));
        }
        if rule.from == Zone::Router {
            return Err(format!(
                "{}: rules cannot start at the router itself.",
                rule.name
            ));
        }
    }

    // ---- VPN ----
    let vpn = &mut config.vpn;
    let vpn_addr = ipv4(vpn.address.trim(), "VPN address")?;
    vpn.address = vpn_addr.to_string();
    vpn.endpoint = vpn.endpoint.trim().to_owned();
    if !vpn.endpoint.is_empty()
        && !name_ok(&vpn.endpoint)
        && vpn.endpoint.parse::<IpAddr>().is_err()
    {
        return Err(
            "VPN: the address to dial must be a name or an address, without a port.".into(),
        );
    }
    if vpn.port == 0 {
        return Err("VPN: ports go from 1 to 65535.".into());
    }
    let tunnel = Net::new(vpn_addr, 24);
    let mut addresses = HashSet::from([vpn_addr]);
    for peer in &mut vpn.peers {
        peer.name = peer.name.trim().to_owned();
        if !label_ok(&peer.name) {
            return Err("VPN: give each device a short name without quotes.".into());
        }
        if !key_ok(&peer.public_key) {
            return Err(format!(
                "VPN: the key for {} is not a WireGuard key.",
                peer.name
            ));
        }
        let address = ipv4(
            peer.address.trim(),
            &format!("VPN address of {}", peer.name),
        )?;
        if !tunnel.contains(address) || !addresses.insert(address) {
            return Err(format!(
                "VPN: {} needs its own address inside {}.",
                peer.name,
                tunnel.cidr()
            ));
        }
        peer.address = address.to_string();
    }
    if config.vpn.enabled {
        if tunnel.overlaps(lan) {
            return Err(
                "The VPN's addresses overlap the home network. Give it a different range.".into(),
            );
        }
        if !key_ok(&config.vpn.public_key) {
            return Err("VPN: the router has no key yet.".into());
        }
    }

    check_tunnel(&mut config.tunnel)?;
    check_disguise(&mut config.disguise)?;

    // ---- The rest ----
    let qos = &mut config.qos;
    for mbit in [&mut qos.down_mbit, &mut qos.up_mbit] {
        if !mbit.is_finite() || *mbit < 0.0 {
            return Err("Fair sharing: a speed is a number of Mb/s, such as 21 or 2.8.".into());
        }
        // To the kbit/s, which is what the queues count in. Not refused when
        // it is too high: older settings may hold such a speed, and must load.
        *mbit = ((*mbit * 1000.0).round() / 1000.0).min(f64::from(MAX_MBIT));
    }
    if qos.enabled && (qos.down_mbit == 0.0 || qos.up_mbit == 0.0) {
        return Err("Fair sharing needs your line's real download and upload speeds.".into());
    }
    config.ddns.hostname = config.ddns.hostname.trim().to_ascii_lowercase();
    config.ddns.url = config.ddns.url.trim().to_owned();
    if config.ddns.enabled {
        if !name_ok(&config.ddns.hostname) {
            return Err("Name on the internet: enter the name, such as myhome.duckdns.org.".into());
        }
        if !url_ok(&config.ddns.url) {
            return Err(
                "Name on the internet: the update address must start with https://.".into(),
            );
        }
    }
    let provider = &mut config.budget.provider;
    provider.number = provider.number.trim().to_owned();
    match provider.kind {
        ProviderKind::None => {}
        ProviderKind::We => {
            // A landline with its area code: 02 and eight digits in Cairo,
            // 0 and two digits and seven elsewhere.
            let number = &provider.number;
            if !(9..=11).contains(&number.len())
                || !number.starts_with('0')
                || !number.bytes().all(|b| b.is_ascii_digit())
            {
                return Err("Data budget: enter the WE landline number with its area code, digits only, such as 0223456789.".into());
            }
            if provider.password.is_empty() || provider.password.chars().any(char::is_control) {
                return Err(
                    "Data budget: enter the password of the WE account, as on my.te.eg.".into(),
                );
            }
        }
    }
    let budget = &config.budget;
    if budget.enabled && !(1..=Budget::MAX_GB).contains(&budget.allowance_gb) {
        return Err("Data budget: enter the allowance in GB, from 1 to 100,000.".into());
    }
    if !(1..=31).contains(&budget.reset_day) {
        return Err("Data budget: the renewal day is a day of the month, 1 to 31.".into());
    }
    if !(1..=MAX_MBIT).contains(&budget.slow_mbit) {
        return Err("Data budget: slow devices to between 1 and 10,000 Mb/s.".into());
    }
    if budget.action == BudgetAction::Block && budget.everyone {
        return Err(
            "Data budget: blocking is only for the devices you choose, never for every device."
                .into(),
        );
    }
    if config.qos.default_limit_mbit > MAX_MBIT {
        return Err("A speed limit above 10,000 Mb/s is no limit.".into());
    }
    if !(1..=100).contains(&budget.warn_percent) {
        return Err("Data budget: warn at a share from 1 to 100%.".into());
    }
    for route in &mut config.routes {
        route.dest = route.dest.trim().to_owned();
        let net = Net::parse(&route.dest).ok_or_else(|| {
            format!(
                "Route: \"{}\" is not a network like 10.20.0.0/16.",
                route.dest
            )
        })?;
        route.dest = net.cidr();
        route.via = ipv4(route.via.trim(), "Route gateway")?.to_string();
    }

    // ---- Devices ----
    let mut seen = HashSet::new();
    let mut fixed = HashSet::new();
    let mut kept: Vec<DeviceRule> = Vec::new();
    for mut rule in std::mem::take(&mut config.devices) {
        rule.mac = mac_norm(&rule.mac)
            .ok_or_else(|| format!("\"{}\" is not a hardware address.", rule.mac))?;
        rule.fixed_ip = rule.fixed_ip.trim().to_owned();
        if !rule.fixed_ip.is_empty() {
            let ip = ipv4(&rule.fixed_ip, "Fixed address")?;
            if !lan.contains(ip) || ip == lan_addr || ip == lan.base() {
                return Err(format!(
                    "{ip} cannot be reserved: it is not a free address inside {}.",
                    lan.cidr()
                ));
            }
            if !fixed.insert(ip) {
                return Err(format!("{ip} is reserved for two devices."));
            }
            rule.fixed_ip = ip.to_string();
        }
        // A rule written by hand, for a limit say, may leave the bedtime
        // out: it gets the usual times.
        let usual = DeviceRule::new(&rule.mac);
        if rule.bed_from.is_empty() {
            rule.bed_from = usual.bed_from;
        }
        if rule.bed_to.is_empty() {
            rule.bed_to = usual.bed_to;
        }
        if !clock_ok(&rule.bed_from) || !clock_ok(&rule.bed_to) {
            return Err("Bedtime needs times like 23:00.".into());
        }
        if rule.bedtime && rule.bed_from == rule.bed_to {
            return Err("Bedtime starts and ends at the same minute.".into());
        }
        if rule.limit_mbit > MAX_MBIT || rule.limit_up_mbit > MAX_MBIT {
            return Err("A speed limit above 10,000 Mb/s is no limit.".into());
        }
        if rule.limit_up_mbit > 0 && rule.limit_mbit == 0 {
            return Err(format!(
                "{}: an upload limit needs a download limit too.",
                rule.mac
            ));
        }
        if rule.unlimited && rule.limit_mbit > 0 {
            return Err(format!(
                "{}: a device cannot have a limit and no limit.",
                rule.mac
            ));
        }
        if !seen.insert(rule.mac.clone()) {
            return Err(format!("{} has two sets of rules.", rule.mac));
        }
        if !rule.is_empty() {
            kept.push(rule);
        }
    }
    kept.sort_by(|a, b| a.mac.cmp(&b.mac));
    config.devices = kept;
    Ok(config)
}

/// Settings that are fine one by one and do not work together. Apart from
/// [`check`], which also guards what is loaded at start: a router must come
/// up with settings that an earlier version accepted.
pub fn conflicts(config: &Config) -> Result<(), String> {
    let lan = lan_net(config);
    // The last address of a network reaches everyone on it.
    let last = |net: Net| Ipv4Addr::from(u32::from(net.base()) | !net.mask_bits());
    let own = |net: Net| net.addr != net.base() && net.addr != last(net);
    if !own(lan) {
        return Err("Home network: the router cannot take the network's last address.".into());
    }
    if config.dhcp.enabled {
        let ends = [&config.dhcp.start, &config.dhcp.end];
        let bad = |ip: Ipv4Addr| ip == lan.base() || ip == last(lan);
        if ends.iter().any(|ip| ip.parse().is_ok_and(bad)) {
            return Err(format!(
                "The first and the last address of {} cannot be handed out.",
                lan.cidr()
            ));
        }
    }
    for rule in &config.devices {
        if rule.fixed_ip.parse() == Ok(last(lan)) {
            return Err(format!(
                "{} cannot be reserved: it is the network's last address.",
                rule.fixed_ip
            ));
        }
    }
    let slowest = config.qos.down_mbit.min(config.qos.up_mbit);
    if config.qos.enabled && slowest < MIN_LINE_MBIT {
        return Err("Fair sharing: a line's speed is at least 0.1 Mb/s.".into());
    }
    let mut nets = vec![("home network", lan)];
    if config.wifi.enabled && config.wifi.guest.enabled {
        let guest = guest_net(config);
        if !own(guest) || !guest.addr.is_private() {
            return Err(
                "Guest network: use a private address for the router, such as 192.168.9.1.".into(),
            );
        }
        nets.push(("guest network", guest));
    }
    if config.vpn.enabled {
        nets.push(("VPN", vpn_net(config)));
        let taken = config.firewall.forwards.iter().find(|f| {
            f.enabled && f.port == config.vpn.port && protos(f.proto).contains(&Proto::Udp)
        });
        if let Some(forward) = taken {
            return Err(format!(
                "{}: internet port {} is the VPN's own. Forward another one, or only TCP.",
                forward.name, forward.port
            ));
        }
    }
    if config.wan.mode == WanMode::Static {
        nets.extend(Net::parse(&config.wan.address).map(|net| ("internet side", net)));
    }
    for (i, (name, net)) in nets.iter().enumerate() {
        if let Some((other, _)) = nets[..i].iter().find(|(_, o)| o.overlaps(*net)) {
            return Err(format!(
                "The {other} and the {name} use the same addresses. Give one of them a different range."
            ));
        }
    }
    Ok(())
}

/// Tidies the remote server's details, and checks them when it is used.
/// Until then they may be half filled in.
fn check_tunnel(tunnel: &mut Tunnel) -> Result<(), String> {
    let refuse = |what: &str| Err(format!("Remote server: {what}"));
    for text in [
        &mut tunnel.name,
        &mut tunnel.host,
        &mut tunnel.sni,
        &mut tunnel.id,
        &mut tunnel.public_key,
        &mut tunnel.short_id,
        &mut tunnel.pin,
        &mut tunnel.path,
        &mut tunnel.host_header,
        &mut tunnel.user,
        &mut tunnel.host_key,
    ] {
        *text = text.trim().to_owned();
        if text.len() > 2000 || text.chars().any(char::is_control) {
            return refuse("one of its details is not a single line of text.");
        }
    }
    if !tunnel.name.is_empty() && !label_ok(&tunnel.name) {
        return refuse("give it a short name without quotes.");
    }
    tunnel.host = tunnel.host.trim_matches(['[', ']']).to_ascii_lowercase();
    tunnel.sni = tunnel.sni.to_ascii_lowercase();
    tunnel.host_header = tunnel.host_header.to_ascii_lowercase();
    // Links carry base64 in the form that needs no escaping.
    tunnel.pin = tunnel.pin.replace('-', "+").replace('_', "/");
    if tunnel.pin.len() == 43 {
        tunnel.pin.push('=');
    }
    // As `ssh-keyscan` prints it: the server, the kind of key, the key.
    let words: Vec<&str> = tunnel.host_key.split_whitespace().collect();
    if let Some(at) = words
        .iter()
        .position(|word| word.starts_with("ssh-") || word.starts_with("ecdsa-"))
    {
        tunnel.host_key = words[at..].iter().take(2).copied().collect::<Vec<_>>().join(" ");
    }
    if !tunnel.enabled {
        return Ok(());
    }
    if let Some(what) = tunnel.missing() {
        return refuse(&format!("fill in {what} first."));
    }
    if !name_ok(&tunnel.host) && tunnel.host.parse::<IpAddr>().is_err() {
        return refuse("its address must be a name or an address, without a port.");
    }
    let named = |text: &str| text.is_empty() || name_ok(text);
    if tunnel.kind != TunnelKind::Ssh && !named(&tunnel.sni) {
        return refuse("the site name to show must look like www.example.com.");
    }
    let hex = |text: &str| text.chars().all(|c| c.is_ascii_hexdigit());
    let sha256 = |text: &str| {
        let digits = text.strip_suffix('=').unwrap_or_default();
        let known = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '/');
        digits.len() == 43 && digits.chars().all(known)
    };
    let uuid = |text: &str| {
        let sizes: Vec<usize> = text.split('-').map(str::len).collect();
        sizes == [8, 4, 4, 4, 12] && hex(&text.replace('-', ""))
    };
    match tunnel.kind {
        TunnelKind::Reality | TunnelKind::Websocket if !uuid(&tunnel.id) => refuse(
            "the user ID must look like b831381d-6324-4d53-ad4f-8cda48b30811.",
        ),
        TunnelKind::Reality
            if tunnel.public_key.len() != 43
                || !tunnel
                    .public_key
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) =>
        {
            refuse("the public key must be 43 letters, digits, - and _.")
        }
        TunnelKind::Reality
            if !hex(&tunnel.short_id)
                || tunnel.short_id.len() > 16
                || tunnel.short_id.len() % 2 != 0 =>
        {
            refuse("the short ID must be up to 16 digits and letters a to f, in pairs.")
        }
        TunnelKind::Trojan | TunnelKind::Websocket | TunnelKind::SshTls
            if !tunnel.pin.is_empty() && !sha256(&tunnel.pin) => {
            refuse("the server's key fingerprint must be 43 letters, digits, + and /, and then =.")
        }
        TunnelKind::Websocket if !tunnel.path.starts_with('/') => {
            refuse("the path must start with /.")
        }
        TunnelKind::Websocket if !named(&tunnel.host_header) => {
            refuse("the Host header must look like www.example.com.")
        }
        TunnelKind::Ssh | TunnelKind::SshTls if tunnel.host_key.split(' ').count() != 2 => refuse(
            "the host key must look like ssh-ed25519 AAAA… The command ssh-keyscan shows it.",
        ),
        _ => Ok(()),
    }
}

/// The site's name in what a person typed or pasted: in
/// `https://www.example.com/page` it is `www.example.com`.
pub fn site(text: &str) -> String {
    let text = text.trim().to_ascii_lowercase();
    let text = text.split_once("://").map_or(text.as_str(), |(_, rest)| rest);
    let host = text.split(['/', ':']).next().unwrap_or_default();
    host.trim_start_matches("*.").trim_matches('.').to_owned()
}

fn check_disguise(disguise: &mut Disguise) -> Result<(), String> {
    let mut seen = HashSet::new();
    disguise.sites = disguise.sites.iter().map(|text| site(text)).collect();
    disguise.sites.retain(|name| !name.is_empty() && seen.insert(name.clone()));
    disguise.decoy = site(&disguise.decoy);
    if let Some(bad) = disguise.sites.iter().find(|name| !name_ok(name)) {
        return Err(format!("Filter bypass: \"{bad}\" is not a name like example.com."));
    }
    // A longer name would not fit in one packet with the rest.
    if !name_ok(&disguise.decoy) || disguise.decoy.len() > 100 {
        return Err("Filter bypass: the decoy needs a site name like www.example.com.".into());
    }
    if disguise.ttl == 0 {
        return Err("Filter bypass: the decoy has to get past at least one router.".into());
    }
    Ok(())
}

fn check_ssid(ssid: &str, what: &str) -> Result<(), String> {
    let ok = !ssid.is_empty()
        && ssid.len() <= 32
        && ssid.trim() == ssid
        && !ssid.chars().any(|c| c.is_control());
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{what}: the network name must be 1 to 32 characters."
        ))
    }
}

fn check_passphrase(password: &str, what: &str) -> Result<(), String> {
    let ok = (8..=63).contains(&password.len())
        && password
            .chars()
            .all(|c| c.is_ascii() && !c.is_ascii_control());
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{what}: the password must be 8 to 63 plain characters."
        ))
    }
}

/// `Both` as its two protocols.
pub fn protos(proto: Proto) -> &'static [Proto] {
    match proto {
        Proto::Tcp => &[Proto::Tcp],
        Proto::Udp => &[Proto::Udp],
        Proto::Both => &[Proto::Tcp, Proto::Udp],
    }
}

// ---- Differences in words ---------------------------------------------------

struct Diff(Vec<String>);

impl Diff {
    fn value<T: PartialEq + std::fmt::Display>(&mut self, what: &str, old: &T, new: &T) {
        if old != new {
            self.0.push(format!("{what}: {old} to {new}"));
        }
    }

    fn text(&mut self, what: &str, old: &str, new: &str) {
        if old != new {
            let show = |s: &str| {
                if s.is_empty() {
                    "none".to_owned()
                } else {
                    s.to_owned()
                }
            };
            self.0
                .push(format!("{what}: {} to {}", show(old), show(new)));
        }
    }

    fn secret(&mut self, what: &str, old: &str, new: &str) {
        if old != new {
            self.0.push(format!("{what} changed"));
        }
    }

    fn switch(&mut self, what: &str, old: bool, new: bool) {
        if old != new {
            self.0.push(format!(
                "{what} switched {}",
                if new { "on" } else { "off" }
            ));
        }
    }

    /// Items with an identity: reports each one added, removed or changed.
    fn list<T: PartialEq, K: PartialEq>(
        &mut self,
        what: &str,
        old: &[T],
        new: &[T],
        key: impl Fn(&T) -> K,
        name: impl Fn(&T) -> String,
    ) {
        for item in new {
            match old.iter().find(|o| key(o) == key(item)) {
                None => self.0.push(format!("{what} added: {}", name(item))),
                Some(before) if before != item => {
                    self.0.push(format!("{what} changed: {}", name(item)))
                }
                Some(_) => {}
            }
        }
        for item in old {
            if !new.iter().any(|n| key(n) == key(item)) {
                self.0.push(format!("{what} removed: {}", name(item)));
            }
        }
    }
}

/// How `new` differs from `old`, one line per difference. `name_of` turns a
/// hardware address into the device's name.
pub fn changes(old: &Config, new: &Config, name_of: &dyn Fn(&str) -> String) -> Vec<String> {
    let mut d = Diff(Vec::new());
    let (a, b) = (&old.wan, &new.wan);
    d.text("Internet port", &a.iface, &b.iface);
    if a.mode != b.mode {
        let word = |m: WanMode| match m {
            WanMode::Dhcp => "automatic",
            WanMode::Static => "fixed address",
            WanMode::Pppoe => "PPPoE",
            WanMode::Shared => "shared subnet with the modem",
        };
        d.0.push(format!(
            "Internet connection: {} to {}",
            word(a.mode),
            word(b.mode)
        ));
    }
    d.text("Internet address", &a.address, &b.address);
    d.text("Internet gateway", &a.gateway, &b.gateway);
    d.text("PPPoE user", &a.username, &b.username);
    d.secret("PPPoE password", &a.password, &b.password);
    d.value("Packet size", &a.mtu, &b.mtu);
    d.text("Hardware address shown to the provider", &a.mac, &b.mac);
    d.switch("IPv6", a.ipv6, b.ipv6);
    d.switch("Answering pings from the internet", a.ping, b.ping);

    let (a, b) = (&old.lan, &new.lan);
    d.text("Router address", &a.address, &b.address);
    d.value(
        "Home network size",
        &format!("/{}", a.prefix),
        &format!("/{}", b.prefix),
    );
    d.text("Local name ending", &a.domain, &b.domain);
    d.text(
        "Home network ports",
        &a.ifaces.join(", "),
        &b.ifaces.join(", "),
    );

    let (a, b) = (&old.dhcp, &new.dhcp);
    d.switch("Handing out addresses", a.enabled, b.enabled);
    d.text(
        "Addresses handed out",
        &format!("{} to {}", a.start, a.end),
        &format!("{} to {}", b.start, b.end),
    );
    d.value("Hours an address is kept", &a.lease_hours, &b.lease_hours);

    let (a, b) = (&old.dns, &new.dns);
    d.text(
        "DNS servers",
        &a.upstream.join(", "),
        &b.upstream.join(", "),
    );
    d.switch("Blocking ads and trackers", a.block_ads, b.block_ads);
    d.switch("Blocking adult sites", a.block_adult, b.block_adult);
    d.list(
        "Blocklist",
        &a.lists,
        &b.lists,
        |l| l.clone(),
        |l| l.clone(),
    );
    d.list(
        "Local name",
        &a.records,
        &b.records,
        |r| r.name.clone(),
        |r| format!("{} at {}", r.name, r.ip),
    );
    d.list(
        "Always allowed",
        &a.allow,
        &b.allow,
        |n| n.clone(),
        |n| n.clone(),
    );
    d.list(
        "Always blocked",
        &a.deny,
        &b.deny,
        |n| n.clone(),
        |n| n.clone(),
    );

    let (a, b) = (&old.wifi, &new.wifi);
    d.switch("Wi-Fi", a.enabled, b.enabled);
    d.text("Wi-Fi card", &a.iface, &b.iface);
    d.text("Wi-Fi name", &a.ssid, &b.ssid);
    d.secret("Wi-Fi password", &a.password, &b.password);
    if a.security != b.security {
        d.0.push("Wi-Fi security changed".into());
    }
    if a.band != b.band {
        let word = |band: Band| if band == Band::G2 { "2.4 GHz" } else { "5 GHz" };
        d.0.push(format!("Wi-Fi band: {} to {}", word(a.band), word(b.band)));
    }
    d.value("Wi-Fi channel", &a.channel, &b.channel);
    d.value("Wi-Fi width in MHz", &a.width, &b.width);
    d.switch("Hiding the Wi-Fi name", a.hidden, b.hidden);
    d.text("Wi-Fi country", &a.country, &b.country);
    d.switch("Guest Wi-Fi", a.guest.enabled, b.guest.enabled);
    d.text("Guest Wi-Fi name", &a.guest.ssid, &b.guest.ssid);
    d.secret("Guest Wi-Fi password", &a.guest.password, &b.guest.password);
    d.text("Guest network address", &a.guest.address, &b.guest.address);

    d.list(
        "Port forward",
        &old.firewall.forwards,
        &new.firewall.forwards,
        |f| f.id,
        |f| f.name.clone(),
    );
    d.list(
        "Firewall rule",
        &old.firewall.rules,
        &new.firewall.rules,
        |r| r.id,
        |r| r.name.clone(),
    );

    let (a, b) = (&old.vpn, &new.vpn);
    d.switch("VPN", a.enabled, b.enabled);
    d.value("VPN port", &a.port, &b.port);
    d.text("VPN address", &a.address, &b.address);
    d.text("VPN address to dial", &a.endpoint, &b.endpoint);
    d.secret("VPN key", &a.public_key, &b.public_key);
    d.list(
        "VPN device",
        &a.peers,
        &b.peers,
        |p| p.id,
        |p| p.name.clone(),
    );

    let (a, b) = (&old.tunnel, &new.tunnel);
    d.switch("Remote server", a.enabled, b.enabled);
    d.text("Remote server's name", &a.name, &b.name);
    if a.kind != b.kind {
        let word = |kind: TunnelKind| match kind {
            TunnelKind::Reality => "REALITY",
            TunnelKind::Websocket => "WebSocket",
            TunnelKind::Trojan => "Trojan",
            TunnelKind::Ssh => "SSH",
            TunnelKind::SshTls => "SSH over TLS",
        };
        d.0.push(format!(
            "Kind of tunnel: {} to {}",
            word(a.kind),
            word(b.kind)
        ));
    }
    d.text("Remote server's address", &a.host, &b.host);
    d.value("Remote server's port", &a.port, &b.port);
    d.text("Site name shown (SNI)", &a.sni, &b.sni);
    d.text("Path on the remote server", &a.path, &b.path);
    d.text("Host header", &a.host_header, &b.host_header);
    d.text("Login on the remote server", &a.user, &b.user);
    let login = |t: &Tunnel| {
        [&t.id, &t.password, &t.private_key, &t.short_id].map(String::clone)
    };
    if login(a) != login(b) || a.vision != b.vision {
        d.0.push("Login for the remote server changed".into());
    }
    d.secret("Remote server's public key", &a.public_key, &b.public_key);
    d.secret("Remote server's key fingerprint", &a.pin, &b.pin);
    d.secret("Remote server's host key", &a.host_key, &b.host_key);
    if a.who != b.who {
        d.0.push(format!(
            "Through the remote server: {}",
            match b.who {
                TunnelUse::Everyone => "every device",
                TunnelUse::Chosen => "only chosen devices",
            }
        ));
    }
    d.switch("Guests through the remote server", a.guests, b.guests);
    if a.fallback != b.fallback {
        d.0.push(format!(
            "Without the remote server: {}",
            match b.fallback {
                Fallback::Block => "no internet",
                Fallback::Direct => "the normal way out",
            }
        ));
    }
    d.switch("Looking names up through the remote server", a.dns, b.dns);

    let (a, b) = (&old.disguise, &new.disguise);
    d.switch("Filter bypass", a.enabled, b.enabled);
    if a.method != b.method {
        d.0.push(format!(
            "Filter bypass: {}",
            match b.method {
                DisguiseMethod::Split => "split the site's name",
                DisguiseMethod::Reorder => "split the site's name, last part first",
                DisguiseMethod::Decoy => "send a decoy first",
            }
        ));
    }
    let sites = |d: &Disguise| {
        if d.sites.is_empty() {
            "every site".to_owned()
        } else {
            d.sites.join(", ")
        }
    };
    d.text("Sites for the filter bypass", &sites(a), &sites(b));
    d.text("Site the decoy names", &a.decoy, &b.decoy);
    d.value("Routers the decoy gets past", &a.ttl, &b.ttl);
    d.switch("Refusing QUIC", a.no_quic, b.no_quic);

    let (a, b) = (&old.qos, &new.qos);
    d.switch("Fair sharing", a.enabled, b.enabled);
    d.value("Line download speed in Mb/s", &a.down_mbit, &b.down_mbit);
    d.value("Line upload speed in Mb/s", &a.up_mbit, &b.up_mbit);
    let limit = |mbit: u32| {
        if mbit == 0 {
            String::new()
        } else {
            format!("{mbit} Mb/s")
        }
    };
    d.text(
        "Speed limit for devices without their own",
        &limit(a.default_limit_mbit),
        &limit(b.default_limit_mbit),
    );

    let (a, b) = (&old.ddns, &new.ddns);
    d.switch("Name on the internet", a.enabled, b.enabled);
    d.text("Name on the internet", &a.hostname, &b.hostname);
    d.secret("Update address for the name", &a.url, &b.url);

    let (a, b) = (&old.budget, &new.budget);
    d.switch("Data budget", a.enabled, b.enabled);
    d.value("Data allowance in GB", &a.allowance_gb, &b.allowance_gb);
    d.value("Day the data allowance renews", &a.reset_day, &b.reset_day);
    d.value(
        "Data budget warning at percent",
        &a.warn_percent,
        &b.warn_percent,
    );
    d.switch(
        "Warning when a day uses more than its share",
        a.pace,
        b.pace,
    );
    if a.action != b.action {
        let word = |action: BudgetAction| match action {
            BudgetAction::Alert => "only warn",
            BudgetAction::Slow => "slow devices down",
            BudgetAction::Block => "cut chosen devices off",
        };
        d.0.push(format!(
            "When the data budget runs low: {} to {}",
            word(a.action),
            word(b.action)
        ));
    }
    if a.everyone != b.everyone {
        let word = |everyone| {
            if everyone {
                "every device"
            } else {
                "chosen devices"
            }
        };
        d.0.push(format!(
            "Held back when the data budget runs low: {} to {}",
            word(a.everyone),
            word(b.everyone)
        ));
    }
    d.value(
        "Speed when the data budget runs low, Mb/s",
        &a.slow_mbit,
        &b.slow_mbit,
    );
    let (a, b) = (&a.provider, &b.provider);
    if a.kind != b.kind {
        let word = |kind: ProviderKind| match kind {
            ProviderKind::None => "none",
            ProviderKind::We => "WE",
        };
        d.0.push(format!(
            "Login to the provider's account: {} to {}",
            word(a.kind),
            word(b.kind)
        ));
    }
    d.text("Number of the provider's account", &a.number, &b.number);
    d.secret(
        "Password of the provider's account",
        &a.password,
        &b.password,
    );

    d.list(
        "Route",
        &old.routes,
        &new.routes,
        |r| r.id,
        |r| format!("{} through {}", r.dest, r.via),
    );

    // Devices: say what changed about each, by name.
    let blank = DeviceRule::default();
    let macs: Vec<&String> = old
        .devices
        .iter()
        .chain(&new.devices)
        .map(|r| &r.mac)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    for mac in macs {
        let before = old.rule_for(mac).unwrap_or(&blank);
        let after = new.rule_for(mac).unwrap_or(&blank);
        let who = name_of(mac);
        if before.blocked != after.blocked {
            d.0.push(format!(
                "{who}: internet {}",
                if after.blocked {
                    "blocked"
                } else {
                    "allowed again"
                }
            ));
        }
        d.text(
            &format!("{who}: reserved address"),
            &before.fixed_ip,
            &after.fixed_ip,
        );
        let bed = |r: &DeviceRule| {
            if r.bedtime {
                format!("{} to {}", r.bed_from, r.bed_to)
            } else {
                String::new()
            }
        };
        d.text(&format!("{who}: bedtime"), &bed(before), &bed(after));
        let limit = |r: &DeviceRule| match r.own_limit() {
            None if r.unlimited => "none".to_owned(),
            None => String::new(),
            Some((down, up)) if down == up => format!("{down} Mb/s"),
            Some((down, up)) => format!("{down} Mb/s down, {up} Mb/s up"),
        };
        let shown = |r: &DeviceRule| {
            let text = limit(r);
            if text.is_empty() {
                "the house default".to_owned()
            } else {
                text
            }
        };
        if limit(before) != limit(after) {
            d.0.push(format!(
                "{who}: speed limit: {} to {}",
                shown(before),
                shown(after)
            ));
        }
        d.switch(
            &format!("{who}: held back when the data budget runs low"),
            before.hold,
            after.hold,
        );
        d.switch(
            &format!("{who}: remote server"),
            before.tunnel,
            after.tunnel,
        );
    }
    if d.0.is_empty() && old != new {
        // The page offers Apply only when there is something to name.
        d.0.push("The order of the entries changed".into());
    }
    d.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use beacon_proto::net::{Forward, Peer, ProviderLogin};

    pub fn sample() -> Config {
        let mut config = Config::default();
        config.wan.iface = "enp1s0".into();
        config.lan.ifaces = vec!["enp2s0".into()];
        config
    }

    #[test]
    fn filter_bypass_takes_pasted_addresses() {
        let mut config = sample();
        config.disguise.sites =
            [" https://www.Example.com/a?b", "*.example.org", "example.org.", ""]
                .map(str::to_owned)
                .to_vec();
        let kept = check(config.clone()).unwrap();
        assert_eq!(kept.disguise.sites, ["www.example.com", "example.org"]);
        assert_eq!(check(kept.clone()).unwrap(), kept);
        config.disguise.sites = vec!["a b".into()];
        assert!(check(config.clone()).unwrap_err().contains("\"a b\""));
        config.disguise.sites.clear();
        config.disguise.decoy.clear();
        assert!(check(config.clone()).unwrap_err().contains("decoy"));
        config.disguise = Disguise { ttl: 0, ..Disguise::default() };
        assert!(check(config).unwrap_err().contains("router"));

        let mut on = kept.clone();
        on.disguise.enabled = true;
        on.disguise.method = DisguiseMethod::Decoy;
        on.disguise.sites.clear();
        assert_eq!(
            changes(&kept, &on, &|mac| mac.to_owned()),
            [
                "Filter bypass switched on",
                "Filter bypass: send a decoy first",
                "Sites for the filter bypass: www.example.com, example.org to every site",
            ]
        );
    }

    #[test]
    fn the_default_configuration_is_valid() {
        assert_eq!(check(Config::default()).unwrap(), Config::default());
        check(sample()).unwrap();
    }

    #[test]
    fn dns_records_may_be_wildcards() {
        let with = |name: &str| {
            let mut config = sample();
            config.dns.records = vec![beacon_proto::net::Record {
                name: name.into(),
                ip: "192.168.1.9".into(),
            }];
            check(config)
        };
        assert_eq!(with("*.Box.").unwrap().dns.records[0].name, "*.box");
        with("nas.lan").unwrap();
        for bad in ["*", "*.", "a.*.lan", "*box", "*.*.box"] {
            assert!(with(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn networks_know_their_bounds() {
        let net = Net::parse("192.168.1.77/24").unwrap();
        assert_eq!(net.cidr(), "192.168.1.0/24");
        assert_eq!(net.mask().to_string(), "255.255.255.0");
        assert!(net.contains("192.168.1.254".parse().unwrap()));
        assert!(!net.contains("192.168.2.1".parse().unwrap()));
        assert!(net.overlaps(Net::parse("192.168.0.0/16").unwrap()));
        assert!(!net.overlaps(Net::parse("10.8.0.0/24").unwrap()));
        assert!(Net::parse("1.2.3.4/33").is_none());
    }

    #[test]
    fn anything_that_could_break_out_of_a_file_is_refused() {
        let mut config = sample();
        config.wan.iface = "eth0; reboot".into();
        assert!(check(config).is_err());
        let mut config = sample();
        config.lan.domain = "lan\nserver=6.6.6.6".into();
        assert!(check(config).is_err());
        let mut config = sample();
        config.firewall.forwards.push(Forward {
            id: 1,
            name: "web\" accept".into(),
            port: 443,
            to: "192.168.1.10".into(),
            to_port: 443,
            enabled: true,
            ..Forward::default()
        });
        assert!(check(config).is_err());
        let mut config = sample();
        config.dns.upstream = vec!["9.9.9.9\naddress=/#/1.2.3.4".into()];
        assert!(check(config).is_err());
    }

    #[test]
    fn the_address_pool_must_fit_the_network() {
        let mut config = sample();
        config.dhcp.end = "192.168.2.20".into();
        assert!(check(config).unwrap_err().contains("192.168.1.0/24"));
        let mut config = sample();
        config.dhcp.start = "192.168.1.1".into();
        assert!(check(config).unwrap_err().contains("router"));
    }

    #[test]
    fn a_port_can_be_forwarded_once_per_protocol() {
        let forward = |id, proto| Forward {
            id,
            name: format!("f{id}"),
            proto,
            port: 8096,
            to: "192.168.1.10".into(),
            to_port: 8096,
            enabled: true,
        };
        let mut config = sample();
        config.firewall.forwards = vec![forward(1, Proto::Tcp), forward(2, Proto::Udp)];
        check(config.clone()).unwrap();
        config.firewall.forwards.push(forward(3, Proto::Both));
        assert!(check(config).unwrap_err().contains("already forwarded"));
    }

    #[test]
    fn a_data_budget_needs_an_allowance_and_a_day_of_the_month() {
        let mut config = sample();
        config.budget.enabled = true;
        assert!(check(config.clone()).unwrap_err().contains("allowance"));
        config.budget.allowance_gb = 150;
        check(config.clone()).unwrap();
        config.budget.allowance_gb = 100_001;
        assert!(check(config.clone()).is_err());
        config.budget.allowance_gb = 150;
        for day in [0, 32] {
            let mut config = config.clone();
            config.budget.reset_day = day;
            assert!(check(config).unwrap_err().contains("renewal day"), "{day}");
        }
        for percent in [0, 101] {
            let mut config = config.clone();
            config.budget.warn_percent = percent;
            assert!(check(config).unwrap_err().contains("warn"), "{percent}");
        }
        // Off, it needs no allowance; the renewal day still sets the period.
        let mut config = sample();
        config.budget.reset_day = 31;
        check(config).unwrap();
    }

    #[test]
    fn a_we_login_needs_a_landline_and_a_password() {
        let with = |number: &str, password: &str| {
            let mut config = sample();
            config.budget.provider = ProviderLogin {
                kind: ProviderKind::We,
                number: number.into(),
                password: password.into(),
            };
            check(config)
        };
        let config = with(" 0223456789 ", "secret").unwrap();
        assert_eq!(config.budget.provider.number, "0223456789");
        with("034567891", "secret").unwrap();
        for number in [
            "",
            "223456789",
            "02-2345678",
            "02234567890123",
            "٠٢٢٣٤٥٦٧٨٩",
        ] {
            assert!(
                with(number, "secret").unwrap_err().contains("landline"),
                "{number}"
            );
        }
        assert!(with("0223456789", "").unwrap_err().contains("password"));
        assert!(with("0223456789", "a\nb").unwrap_err().contains("password"));
        // Without a provider, nothing is asked for.
        let mut config = sample();
        config.budget.provider.number = "whatever".into();
        check(config).unwrap();
    }

    #[test]
    fn limits_and_budget_actions_stay_within_bounds() {
        let ok = |change: fn(&mut Config)| {
            let mut config = sample();
            change(&mut config);
            check(config)
        };
        ok(|c| c.qos.default_limit_mbit = 10_000).unwrap();
        assert!(ok(|c| c.qos.default_limit_mbit = 10_001).is_err());
        ok(|c| {
            let rule = c.rule_mut("aa:bb:cc:00:11:22");
            rule.limit_mbit = 8;
            rule.limit_up_mbit = 2;
        })
        .unwrap();
        assert!(ok(|c| c.rule_mut("aa:bb:cc:00:11:22").limit_up_mbit = 2)
            .unwrap_err()
            .contains("download limit too"));
        assert!(ok(|c| {
            let rule = c.rule_mut("aa:bb:cc:00:11:22");
            rule.limit_mbit = 8;
            rule.unlimited = true;
        })
        .unwrap_err()
        .contains("no limit"));
        // A rule that only says "unlimited" or "hold back" is kept.
        let kept = ok(|c| c.rule_mut("aa:bb:cc:00:11:22").unlimited = true).unwrap();
        assert_eq!(kept.devices.len(), 1);
        let kept = ok(|c| c.rule_mut("aa:bb:cc:00:11:22").hold = true).unwrap();
        assert_eq!(kept.devices.len(), 1);
        // Slowing has a floor of 1 Mb/s.
        assert!(ok(|c| c.budget.slow_mbit = 0).unwrap_err().contains("slow"));
        ok(|c| c.budget.slow_mbit = 1).unwrap();
        // Blocking is never for everyone; slowing may be.
        ok(|c| {
            c.budget.action = BudgetAction::Slow;
            c.budget.everyone = true;
        })
        .unwrap();
        assert!(ok(|c| {
            c.budget.action = BudgetAction::Block;
            c.budget.everyone = true;
        })
        .unwrap_err()
        .contains("never for every device"));
    }

    #[test]
    fn a_device_rule_may_leave_its_bedtime_out() {
        let config: Config = serde_json::from_str(
            r#"{"wan":{"iface":"enp1s0"},"lan":{"ifaces":["enp2s0"]},"devices":[{"mac":"AA:BB:CC:00:11:22","hold":true}]}"#,
        )
        .unwrap();
        let config = check(config).unwrap();
        let rule = &config.devices[0];
        assert!(rule.hold && !rule.bedtime);
        assert_eq!(
            (rule.bed_from.as_str(), rule.bed_to.as_str()),
            ("23:00", "07:00")
        );
        // Times that are given must still be times.
        let mut config = config;
        config.devices[0].bed_from = "late".into();
        assert!(check(config).unwrap_err().contains("23:00"));
    }

    #[test]
    fn device_rules_are_tidied() {
        let mut config = sample();
        config.rule_mut("AA-BB-CC-00-11-22").blocked = true;
        config.rule_mut("aa:bb:cc:00:11:33");
        let config = check(config).unwrap();
        // The empty rule is dropped, the other normalised.
        assert_eq!(config.devices.len(), 1);
        assert_eq!(config.devices[0].mac, "aa:bb:cc:00:11:22");
    }

    #[test]
    fn wifi_needs_a_country_and_a_legal_channel() {
        let mut config = sample();
        config.wifi.enabled = true;
        config.wifi.iface = "wlan0".into();
        config.wifi.password = "correct horse".into();
        assert!(check(config.clone()).unwrap_err().contains("country"));
        config.wifi.country = "de".into();
        assert_eq!(check(config.clone()).unwrap().wifi.country, "DE");
        config.wifi.channel = 52;
        assert!(check(config).unwrap_err().contains("channel 52"));
    }

    #[test]
    fn vpn_peers_need_keys_and_their_own_address() {
        let key = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".to_owned();
        let mut config = sample();
        config.vpn.peers.push(Peer {
            id: 1,
            name: "Phone".into(),
            public_key: key.clone(),
            address: "10.8.0.2".into(),
            enabled: true,
        });
        check(config.clone()).unwrap();
        config.vpn.peers[0].address = "10.8.0.1".into();
        assert!(check(config.clone()).is_err());
        config.vpn.peers[0].address = "10.8.0.2".into();
        config.vpn.peers[0].public_key = "short".into();
        assert!(check(config).is_err());
    }

    #[test]
    fn changes_are_said_in_words() {
        let old = sample();
        let mut new = sample();
        new.wan.mtu = 1492;
        new.wifi.password = "a new secret".into();
        new.rule_mut("aa:bb:cc:00:11:22").blocked = true;
        new.firewall.forwards.push(Forward {
            id: 1,
            name: "Jellyfin".into(),
            ..Forward::default()
        });
        new.budget.enabled = true;
        new.budget.allowance_gb = 150;
        new.budget.reset_day = 17;
        new.budget.warn_percent = 90;
        new.budget.pace = false;
        new.budget.action = BudgetAction::Slow;
        new.budget.everyone = true;
        new.budget.slow_mbit = 4;
        new.budget.provider = ProviderLogin {
            kind: ProviderKind::We,
            number: "0223456789".into(),
            password: "a provider secret".into(),
        };
        new.qos.default_limit_mbit = 20;
        let rule = new.rule_mut("aa:bb:cc:00:11:22");
        rule.limit_mbit = 8;
        rule.limit_up_mbit = 2;
        rule.hold = true;
        let lines = changes(&old, &new, &|_| "Door camera".to_owned());
        assert_eq!(
            lines,
            [
                "Packet size: 1500 to 1492",
                "Wi-Fi password changed",
                "Port forward added: Jellyfin",
                "Speed limit for devices without their own: none to 20 Mb/s",
                "Data budget switched on",
                "Data allowance in GB: 0 to 150",
                "Day the data allowance renews: 1 to 17",
                "Data budget warning at percent: 80 to 90",
                "Warning when a day uses more than its share switched off",
                "When the data budget runs low: only warn to slow devices down",
                "Held back when the data budget runs low: chosen devices to every device",
                "Speed when the data budget runs low, Mb/s: 2 to 4",
                "Login to the provider's account: none to WE",
                "Number of the provider's account: none to 0223456789",
                "Password of the provider's account changed",
                "Door camera: internet blocked",
                "Door camera: speed limit: the house default to 8 Mb/s down, 2 Mb/s up",
                "Door camera: held back when the data budget runs low switched on",
            ]
        );
        // The secret itself is never in the text.
        assert!(!lines.join(" ").contains("a new secret"));
        assert!(!lines.join(" ").contains("a provider secret"));
        assert!(changes(&old, &old, &|m| m.to_owned()).is_empty());
    }

    #[test]
    fn clock_times() {
        assert_eq!(clock_minutes("23:05"), Some(23 * 60 + 5));
        assert_eq!(clock_minutes("24:00"), None);
        assert_eq!(clock_minutes("7:00"), None);
    }

    #[test]
    fn shared_subnet_keeps_the_modem_out_of_the_pool_and_on_the_same_network() {
        let mut config = sample();
        config.wan.mode = WanMode::Shared;
        config.wan.ipv6 = false;
        config.wan.gateway = "10.10.10.1".into();
        config.lan.address = "10.10.10.254".into();
        config.dhcp.start = "10.10.10.50".into();
        config.dhcp.end = "10.10.10.240".into();
        check(config.clone()).unwrap();
        config.wan.gateway = "192.168.1.1".into();
        assert!(check(config.clone()).unwrap_err().contains("inside"));
        config.wan.gateway = "10.10.10.254".into();
        assert!(check(config.clone()).is_err());
        config.wan.gateway = "10.10.10.100".into();
        assert!(check(config).unwrap_err().contains("modem's own"));
    }

    #[test]
    fn a_remote_server_is_checked_once_it_is_used() {
        let mut config = sample();
        config.tunnel.host = " VPN.example.org ".into();
        config.tunnel.host_key = "vpn.example.org ssh-ed25519 AAAAC3Nz comment".into();
        let mut config = check(config).unwrap();
        assert_eq!(config.tunnel.host, "vpn.example.org");
        assert_eq!(config.tunnel.host_key, "ssh-ed25519 AAAAC3Nz");
        let refused = |config: &Config| check(config.clone()).unwrap_err();
        config.tunnel.enabled = true;
        assert!(refused(&config).contains("site name"));
        config.tunnel.sni = "www.example.com".into();
        config.tunnel.id = "me".into();
        config.tunnel.public_key = "A".repeat(43);
        assert!(refused(&config).contains("user ID"));
        config.tunnel.id = "b831381d-6324-4d53-ad4f-8cda48b30811".into();
        assert!(check(config.clone()).is_ok());
        config.tunnel.short_id = "abc".into();
        assert!(refused(&config).contains("short ID"));
        config.tunnel.kind = TunnelKind::Trojan;
        config.tunnel.password = "p".into();
        assert!(check(config.clone()).is_ok());
        for bad in ["A".repeat(42), "é".repeat(22), format!("{}\"", "A".repeat(42))] {
            config.tunnel.pin = bad;
            assert!(refused(&config).contains("key fingerprint"));
        }
        config.tunnel.pin = format!("-_{}", "A".repeat(41));
        assert_eq!(check(config.clone()).unwrap().tunnel.pin, format!("+/{}=", "A".repeat(41)));
        config.tunnel.kind = TunnelKind::Websocket;
        config.tunnel.path = "tunnel".into();
        assert!(refused(&config).contains("path"));
        config.tunnel.kind = TunnelKind::Ssh;
        assert!(refused(&config).contains("user name"));
        config.tunnel.kind = TunnelKind::SshTls;
        config.tunnel.user = "beacon-server".into();
        assert!(check(config.clone()).is_ok());
        config.tunnel.sni = String::new();
        assert!(refused(&config).contains("site name"));
    }

    #[test]
    fn changes_to_the_remote_server_are_named_without_its_secrets() {
        let old = sample();
        let mut new = old.clone();
        new.tunnel.enabled = true;
        new.tunnel.password = "hunter2".into();
        new.tunnel.who = TunnelUse::Chosen;
        new.rule_mut("aa:bb:cc:dd:ee:ff").tunnel = true;
        let said = changes(&old, &new, &|_| "TV".into()).join("\n");
        for line in [
            "Remote server switched on",
            "Login for the remote server changed",
            "Through the remote server: only chosen devices",
            "TV: remote server switched on",
        ] {
            assert!(said.contains(line), "{said}");
        }
        assert!(!said.contains("hunter2"));
    }

    #[test]
    fn settings_that_do_not_work_together_are_refused() {
        let refused = |change: &dyn Fn(&mut Config), word: &str| {
            let mut config = sample();
            conflicts(&config).unwrap();
            change(&mut config);
            // Still fine to start with.
            let config = check(config).unwrap();
            let message = conflicts(&config).unwrap_err();
            assert!(message.contains(word), "{message}");
        };
        refused(&|c| c.lan.address = "192.168.1.255".into(), "last address");
        refused(&|c| c.dhcp.end = "192.168.1.255".into(), "handed out");
        let vpn = |c: &mut Config| {
            c.vpn.enabled = true;
            c.vpn.public_key = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into();
        };
        refused(
            &|c| {
                vpn(c);
                c.firewall.forwards.push(Forward {
                    id: 1,
                    name: "Game".into(),
                    proto: Proto::Both,
                    port: c.vpn.port,
                    to: "192.168.1.10".into(),
                    to_port: 1,
                    enabled: true,
                });
            },
            "VPN's own",
        );
        refused(
            &|c| {
                c.wan.mode = WanMode::Static;
                c.wan.address = "192.168.1.7/24".into();
                c.wan.gateway = "192.168.1.254".into();
            },
            "same addresses",
        );
    }

    #[test]
    fn line_speeds_are_checked_and_named_with_their_decimals() {
        let with = |down: f64, up: f64| {
            let mut config = sample();
            config.qos.enabled = true;
            (config.qos.down_mbit, config.qos.up_mbit) = (down, up);
            check(config)
        };
        let new = with(21.0, 2.8).unwrap();
        conflicts(&new).unwrap();
        assert_eq!(with(21.0, 2.800_04).unwrap().qos.up_mbit, 2.8);
        for (down, up) in [(0.0, 2.8), (21.0, 0.0), (21.0, 0.0004)] {
            assert!(with(down, up)
                .unwrap_err()
                .contains("real download and upload"));
        }
        for bad in [-1.0, f64::NAN, f64::INFINITY] {
            assert!(with(21.0, bad).unwrap_err().contains("such as 21 or 2.8"));
        }
        let config = with(21.0, 0.05).unwrap();
        assert!(conflicts(&config).unwrap_err().contains("at least 0.1"));
        // Settings from before may hold these, and have to load.
        for fast in [20_000.0, f64::MAX] {
            let config = with(fast, fast).unwrap();
            conflicts(&config).unwrap();
            assert_eq!(config.line_kbit(), (9_500_000, 9_500_000));
        }
        let mut old = new.clone();
        (old.qos.down_mbit, old.qos.up_mbit) = (20.0, 3.0);
        assert_eq!(
            changes(&old, &new, &|_| String::new()),
            [
                "Line download speed in Mb/s: 20 to 21",
                "Line upload speed in Mb/s: 3 to 2.8",
            ]
        );
    }

    #[test]
    fn a_new_order_counts_as_a_change() {
        let mut old = sample();
        old.dns.deny = vec!["a.example".into(), "b.example".into()];
        let mut new = old.clone();
        new.dns.deny.reverse();
        let name = |mac: &str| mac.to_owned();
        assert_eq!(changes(&old, &new, &name).len(), 1);
        assert!(changes(&old, &old, &name).is_empty());
    }
}
