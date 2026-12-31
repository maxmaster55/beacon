//! The wire protocol between `beacond`, the router manager, and its page.
//!
//! Two kinds of state travel here. [`Config`] is what the person wants the
//! router to do; it is edited as a draft and only reaches the system when
//! applied and then kept. [`Snapshot`] is what the network is doing now.

use serde::{Deserialize, Serialize};

pub use crate::{Alert, Event, Job, JobState, Level, Range};

/// Protocol version. Bump it when a message changes shape.
pub const VERSION: u32 = 12;

/// The bridge every home-network port joins.
pub const LAN_BRIDGE: &str = "br-lan";
pub const GUEST_BRIDGE: &str = "br-guest";
pub const VPN_IFACE: &str = "wg0";
/// The port traffic for the remote server goes into.
pub const TUNNEL_IFACE: &str = "beacon-tun";
/// Stands in for a stored SSH key: the server never sends the key itself,
/// and getting this back means "keep the one stored".
pub const KEY_KEPT: &str = "(kept)";

// ---- Configuration ----------------------------------------------------------

/// Everything the router is told to do.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub wan: Wan,
    pub lan: Lan,
    pub dhcp: Dhcp,
    pub dns: Dns,
    pub wifi: Wifi,
    pub firewall: Firewall,
    pub vpn: Vpn,
    pub tunnel: Tunnel,
    pub disguise: Disguise,
    pub qos: Qos,
    pub ddns: Ddns,
    pub routes: Vec<Route>,
    pub devices: Vec<DeviceRule>,
    pub budget: Budget,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WanMode {
    /// The provider hands out the address.
    #[default]
    Dhcp,
    Static,
    Pppoe,
    /// Modem and home devices share one subnet; this box remains their gateway.
    Shared,
}

/// The connection to the provider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Wan {
    /// Network port that faces the provider. Empty until one is chosen;
    /// nothing is applied to the system while it is.
    pub iface: String,
    pub mode: WanMode,
    /// For `Static`: address with prefix, such as `203.0.113.7/24`.
    pub address: String,
    pub gateway: String,
    /// For `Pppoe`.
    pub username: String,
    pub password: String,
    pub mtu: u16,
    /// Hardware address to present instead of the port's own. Empty for none.
    pub mac: String,
    pub ipv6: bool,
    /// Answer pings from the internet.
    pub ping: bool,
}

impl Default for Wan {
    fn default() -> Wan {
        Wan {
            iface: String::new(),
            mode: WanMode::Dhcp,
            address: String::new(),
            gateway: String::new(),
            username: String::new(),
            password: String::new(),
            mtu: 1500,
            mac: String::new(),
            ipv6: true,
            ping: false,
        }
    }
}

/// The home network.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lan {
    /// Wired ports bridged into the home network.
    pub ifaces: Vec<String>,
    /// The router's own address on it.
    pub address: String,
    pub prefix: u8,
    /// Ending for local names: `printer.lan`.
    pub domain: String,
}

impl Default for Lan {
    fn default() -> Lan {
        Lan {
            ifaces: Vec::new(),
            address: "192.168.1.1".into(),
            prefix: 24,
            domain: "lan".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Dhcp {
    pub enabled: bool,
    pub start: String,
    pub end: String,
    pub lease_hours: u32,
}

impl Default for Dhcp {
    fn default() -> Dhcp {
        Dhcp {
            enabled: true,
            start: "192.168.1.50".into(),
            end: "192.168.1.250".into(),
            lease_hours: 12,
        }
    }
}

/// A local name that resolves to an address.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub name: String,
    pub ip: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Dns {
    /// Servers that names are looked up at, as addresses.
    pub upstream: Vec<String>,
    pub block_ads: bool,
    pub block_adult: bool,
    /// Extra blocklists, as URLs of hosts files.
    pub lists: Vec<String>,
    pub records: Vec<Record>,
    /// Names that are never blocked, whatever the lists say.
    pub allow: Vec<String>,
    /// Names that are always blocked.
    pub deny: Vec<String>,
}

impl Default for Dns {
    fn default() -> Dns {
        Dns {
            upstream: vec!["9.9.9.9".into(), "1.1.1.1".into()],
            block_ads: false,
            block_adult: false,
            lists: Vec::new(),
            records: Vec::new(),
            allow: Vec::new(),
            deny: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WifiSecurity {
    Wpa2,
    Wpa3,
    /// WPA3, with WPA2 for devices that cannot do it.
    #[default]
    Mixed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Band {
    G2,
    #[default]
    G5,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Guest {
    pub enabled: bool,
    pub ssid: String,
    pub password: String,
    /// The router's address on the guest network; guests get a /24 around it.
    pub address: String,
}

impl Default for Guest {
    fn default() -> Guest {
        Guest {
            enabled: false,
            ssid: "Guests".into(),
            password: String::new(),
            address: "192.168.9.1".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Wifi {
    pub enabled: bool,
    /// The wireless card to run the access point on.
    pub iface: String,
    pub ssid: String,
    pub password: String,
    pub security: WifiSecurity,
    pub band: Band,
    pub channel: u16,
    /// Channel width in MHz: 20, 40 or 80.
    pub width: u16,
    pub hidden: bool,
    /// Two letters, such as `DE`. Radios need it to pick legal channels.
    pub country: String,
    pub guest: Guest,
}

impl Default for Wifi {
    fn default() -> Wifi {
        Wifi {
            enabled: false,
            iface: String::new(),
            ssid: "Home".into(),
            password: String::new(),
            security: WifiSecurity::Mixed,
            band: Band::G5,
            channel: 36,
            width: 80,
            hidden: false,
            country: String::new(),
            guest: Guest::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Proto {
    #[default]
    Tcp,
    Udp,
    Both,
}

/// Lets the internet reach one port of one device at home.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Forward {
    pub id: u32,
    pub name: String,
    pub proto: Proto,
    /// The port on the internet side.
    pub port: u16,
    pub to: String,
    pub to_port: u16,
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Zone {
    #[default]
    Home,
    Internet,
    Guest,
    Vpn,
    /// The router itself.
    Router,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Allow,
    #[default]
    Drop,
    /// Refuse and say so, so the sender does not wait for a timeout.
    Reject,
}

/// A rule of the person's own, checked before the built-in ones.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    pub id: u32,
    pub name: String,
    pub action: Action,
    pub from: Zone,
    pub to: Zone,
    /// Limit to one sender or receiver: an address or `a.b.c.d/nn`. Empty for any.
    pub source: String,
    pub dest: String,
    /// `None` for every protocol.
    pub proto: Option<Proto>,
    /// 0 for every port.
    pub port: u16,
    pub enabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Firewall {
    pub forwards: Vec<Forward>,
    pub rules: Vec<Rule>,
}

/// One of the person's own devices that may connect from outside.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Peer {
    pub id: u32,
    pub name: String,
    pub public_key: String,
    pub address: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Vpn {
    pub enabled: bool,
    pub port: u16,
    /// The router's address inside the tunnel; peers share its /24.
    pub address: String,
    /// The name or address peers dial. Empty: the dynamic name, else the
    /// internet address at the time a peer is added.
    pub endpoint: String,
    /// The router's WireGuard key. The server never sends it: the page
    /// always sees it empty, and an empty value means "keep the one stored".
    pub private_key: String,
    pub public_key: String,
    pub peers: Vec<Peer>,
}

impl Default for Vpn {
    fn default() -> Vpn {
        Vpn {
            enabled: false,
            port: 51820,
            address: "10.8.0.1".into(),
            endpoint: String::new(),
            private_key: String::new(),
            public_key: String::new(),
            peers: Vec::new(),
        }
    }
}

/// How the remote server is spoken to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelKind {
    /// VLESS over REALITY: looks like a visit to the site named in `sni`.
    #[default]
    Reality,
    /// VLESS over a WebSocket, with its own certificate, or known by its key.
    Websocket,
    /// Trojan over TLS, with its own certificate, or known by its key.
    Trojan,
    Ssh,
    /// SSH inside TLS that shows whatever name is in `sni`. The server is
    /// known by its host key, and by `pin` when there is one.
    SshTls,
}

impl TunnelKind {
    /// Whether it is SSH that carries the traffic.
    pub fn is_ssh(self) -> bool {
        matches!(self, TunnelKind::Ssh | TunnelKind::SshTls)
    }
}

/// What happens when the remote server does not answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fallback {
    /// Nothing goes out, so nobody sees this home's own address.
    #[default]
    Block,
    /// Traffic goes out the normal way until the server is back.
    Direct,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelUse {
    /// Everything on the home network, and devices on the VPN.
    #[default]
    Everyone,
    /// The devices whose rule says so.
    Chosen,
}

/// Sends the home's traffic out through a server elsewhere.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tunnel {
    pub enabled: bool,
    pub name: String,
    pub kind: TunnelKind,
    /// The server's name or address.
    pub host: String,
    pub port: u16,
    /// The site name sent in the open when connecting. With REALITY, any
    /// site the server was set up for; with a `pin`, any at all; otherwise
    /// the certificate's name, and empty for `host`.
    pub sni: String,
    /// The user ID, for REALITY and WebSocket.
    pub id: String,
    /// For Trojan, or for SSH without a key.
    pub password: String,
    /// Trojan, WebSocket and SSH over TLS: the SHA-256 of the server's public key, in base64. With it
    /// the server is known by its key, and the certificate's name is free.
    pub pin: String,
    /// REALITY: the server's public key and the short ID.
    pub public_key: String,
    pub short_id: String,
    /// REALITY: whether the server expects the Vision flow.
    pub vision: bool,
    /// WebSocket: the path, and the Host header when it is not `sni`.
    pub path: String,
    pub host_header: String,
    /// SSH: the login, its private key and the server's own public key.
    pub user: String,
    pub private_key: String,
    pub host_key: String,
    pub who: TunnelUse,
    pub guests: bool,
    pub fallback: Fallback,
    /// Look names up from the server too.
    pub dns: bool,
}

impl Default for Tunnel {
    fn default() -> Tunnel {
        Tunnel {
            enabled: false,
            name: String::new(),
            kind: TunnelKind::Reality,
            host: String::new(),
            port: 443,
            sni: String::new(),
            id: String::new(),
            password: String::new(),
            pin: String::new(),
            public_key: String::new(),
            short_id: String::new(),
            vision: true,
            path: "/".into(),
            host_header: String::new(),
            user: String::new(),
            private_key: String::new(),
            host_key: String::new(),
            who: TunnelUse::Everyone,
            guests: false,
            fallback: Fallback::Block,
            dns: true,
        }
    }
}

/// How the start of an HTTPS connection is changed to get past a filter
/// that looks for the site's name. Each does more than the one before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisguiseMethod {
    /// The name goes out in two packets.
    #[default]
    Split,
    /// The same, last packet first.
    Reorder,
    /// The same, after a decoy that names another site.
    Decoy,
}

/// Gets HTTPS past the provider's filters without a server elsewhere.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Disguise {
    pub enabled: bool,
    pub method: DisguiseMethod,
    /// Only for these sites and what is under them. Empty: for every site.
    pub sites: Vec<String>,
    /// The site the decoy names.
    pub decoy: String,
    /// How many routers the decoy gets past before it is thrown away.
    pub ttl: u8,
    /// Refuse QUIC, so that browsers use the connections this works on.
    pub no_quic: bool,
}

impl Default for Disguise {
    fn default() -> Disguise {
        Disguise {
            enabled: false,
            method: DisguiseMethod::Split,
            sites: Vec::new(),
            decoy: "www.google.com".into(),
            ttl: 8,
            no_quic: true,
        }
    }
}

impl Tunnel {
    /// The first thing that has to be filled in before it can be used.
    pub fn missing(&self) -> Option<&'static str> {
        let secure = matches!(self.kind, TunnelKind::Websocket | TunnelKind::Trojan);
        let uuid = matches!(self.kind, TunnelKind::Reality | TunnelKind::Websocket);
        let reality = self.kind == TunnelKind::Reality;
        let ssh = self.kind.is_ssh();
        let ssh_tls = self.kind == TunnelKind::SshTls;
        let by_address = self.host.parse::<std::net::IpAddr>().is_ok();
        [
            (self.host.is_empty(), "the server's address"),
            (self.port == 0, "the server's port"),
            (
                self.sni.is_empty() && (reality || ssh_tls || (secure && by_address)),
                "the site name to show",
            ),
            (uuid && self.id.is_empty(), "the user ID"),
            (reality && self.public_key.is_empty(), "the server's public key"),
            (
                self.kind == TunnelKind::Trojan && self.password.is_empty(),
                "the password",
            ),
            (ssh && self.user.is_empty(), "the user name"),
            (
                ssh && self.password.is_empty() && self.private_key.is_empty(),
                "a password or a private key",
            ),
            (ssh && self.host_key.is_empty(), "the server's host key"),
        ]
        .into_iter()
        .find_map(|(missing, what)| missing.then_some(what))
    }

    /// What to call the server.
    pub fn title(&self) -> &str {
        if self.name.is_empty() {
            "The remote server"
        } else {
            &self.name
        }
    }
}

/// Shares the line fairly when it is full, given its real speeds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Qos {
    pub enabled: bool,
    /// What the line really does, in Mb/s. A slow line's upload needs its
    /// decimals: 2.8, not 3.
    #[serde(serialize_with = "speed")]
    pub down_mbit: f64,
    #[serde(serialize_with = "speed")]
    pub up_mbit: f64,
    /// Each way, for every device without a limit of its own. 0 for none.
    pub default_limit_mbit: u32,
}

/// Writes a whole speed without decimals. Beacon before 0.1.5 reads only
/// those, and going back to it should cost no more than it has to.
fn speed<S: serde::Serializer>(mbit: &f64, to: S) -> Result<S::Ok, S::Error> {
    if mbit.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(mbit) {
        to.serialize_u32(*mbit as u32)
    } else {
        to.serialize_f64(*mbit)
    }
}

/// Keeps a name on the internet pointing at this router.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ddns {
    pub enabled: bool,
    pub hostname: String,
    /// The provider's update address. `{ip}` becomes the current address.
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Route {
    pub id: u32,
    /// Network, such as `10.20.0.0/16`.
    pub dest: String,
    pub via: String,
    pub enabled: bool,
}

/// The provider's data allowance for each billing period.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Budget {
    pub enabled: bool,
    /// Gigabytes per period (1 GB = 2^30 bytes).
    pub allowance_gb: u32,
    /// Day of the month it renews, 1 to 31; a shorter month renews on its
    /// last day. It also sets the period that devices' use is counted for
    /// while the budget is off.
    pub reset_day: u8,
    /// Warn once this share of the allowance is used, 1 to 100.
    pub warn_percent: u8,
    /// Warn when a day uses more than its share of what is left.
    pub pace: bool,
    /// What happens, besides the alerts, once the allowance is used up or
    /// a day has used its share.
    pub action: BudgetAction,
    /// For `Slow`: every device but those marked unlimited, rather than
    /// only those marked to be held back.
    pub everyone: bool,
    /// For `Slow`: each held device's speed, each way.
    pub slow_mbit: u32,
    /// A login to the provider's account, for Beacon to read the figure itself.
    pub provider: ProviderLogin,
}

/// Which provider's account Beacon logs in to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// No login: the figure is entered by hand or left in a file.
    #[default]
    None,
    /// WE (Telecom Egypt), through the my.te.eg account page.
    We,
}

/// The provider account Beacon reads the remaining allowance from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderLogin {
    pub kind: ProviderKind,
    /// The account's number; for WE, the landline with its area code.
    pub number: String,
    pub password: String,
}

/// What the data budget does when it runs low.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetAction {
    /// Only say so.
    #[default]
    Alert,
    /// Slow devices down to `slow_mbit`.
    Slow,
    /// Cut the internet of the devices marked to be held back.
    Block,
}

impl Budget {
    /// The largest allowance Beacon takes, in GB, from the settings or the provider.
    pub const MAX_GB: u32 = 100_000;
}

impl Default for Budget {
    fn default() -> Budget {
        Budget {
            enabled: false,
            allowance_gb: 0,
            reset_day: 1,
            warn_percent: 80,
            pace: true,
            action: BudgetAction::Alert,
            everyone: false,
            slow_mbit: 2,
            provider: ProviderLogin::default(),
        }
    }
}

/// How a device is connected or what infrastructure role it plays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceRole {
    #[default]
    Auto,
    Wired,
    Wireless,
    Ap,
    Modem,
}

/// What the router does about one device, found by hardware address.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceRule {
    pub mac: String,
    /// Always hand it this address. Empty for any.
    pub fixed_ip: String,
    /// No internet. It still reaches the home network.
    pub blocked: bool,
    pub bedtime: bool,
    /// No internet from `bed_from` to `bed_to`, as `HH:MM`.
    pub bed_from: String,
    pub bed_to: String,
    /// Its own speed limit, in Mb/s: downloads, and uploads unless
    /// `limit_up_mbit` says otherwise. 0 for none of its own, so the house
    /// default applies.
    pub limit_mbit: u32,
    /// Its own upload limit, in Mb/s. 0 for the same as `limit_mbit`.
    pub limit_up_mbit: u32,
    /// No house default limit, and not slowed for the data budget.
    pub unlimited: bool,
    /// Held back when the data budget runs low.
    pub hold: bool,
    /// Connection / infrastructure role override (`auto`, `wired`, `wireless`, `ap`, `modem`).
    pub role: DeviceRole,
    /// Goes out through the remote server, when only chosen devices do.
    pub tunnel: bool,
}

impl DeviceRule {
    pub fn new(mac: &str) -> DeviceRule {
        DeviceRule {
            mac: mac.to_owned(),
            bed_from: "23:00".into(),
            bed_to: "07:00".into(),
            ..DeviceRule::default()
        }
    }

    /// True when it says nothing, so it need not be kept.
    pub fn is_empty(&self) -> bool {
        self.fixed_ip.is_empty()
            && !self.blocked
            && !self.bedtime
            && self.limit_mbit == 0
            && self.limit_up_mbit == 0
            && !self.unlimited
            && !self.hold
            && self.role == DeviceRole::Auto
            && !self.tunnel
    }

    /// Its own limits in Mb/s, down and up, when it has them.
    pub fn own_limit(&self) -> Option<(u32, u32)> {
        let up = if self.limit_up_mbit > 0 {
            self.limit_up_mbit
        } else {
            self.limit_mbit
        };
        (self.limit_mbit > 0).then_some((self.limit_mbit, up))
    }
}

/// True for an address the device made up rather than one from its maker:
/// the locally administered bit of the first byte is set. Phones use these
/// for privacy, and may change them.
pub fn is_private_mac(mac: &str) -> bool {
    mac.get(..2)
        .and_then(|byte| u8::from_str_radix(byte, 16).ok())
        .is_some_and(|byte| byte & 0x02 != 0)
}

impl Config {
    /// The part of the line's speed, in percent, that fair sharing holds it
    /// to, so that the queue forms in this router and not in the modem.
    ///
    /// With a modem on the home subnet the line behind it is most often DSL.
    /// What such a line spends on each packet depends on its kind (ATM or
    /// PTM), which cannot be seen from here, so more is left free.
    pub fn line_share(&self) -> u32 {
        match self.wan.mode {
            WanMode::Shared => 85,
            _ => 95,
        }
    }

    /// The speeds fair sharing holds the line to, down and up, in kbit/s.
    pub fn line_kbit(&self) -> (u64, u64) {
        let kbit = |mbit: f64| (mbit * f64::from(self.line_share()) * 10.0).round() as u64;
        (kbit(self.qos.down_mbit), kbit(self.qos.up_mbit))
    }

    pub fn rule_for(&self, mac: &str) -> Option<&DeviceRule> {
        self.devices.iter().find(|rule| rule.mac == mac)
    }

    /// The rule for `mac`, made if there is none yet.
    pub fn rule_mut(&mut self, mac: &str) -> &mut DeviceRule {
        let index = match self.devices.iter().position(|rule| rule.mac == mac) {
            Some(index) => index,
            None => {
                self.devices.push(DeviceRule::new(mac));
                self.devices.len() - 1
            }
        };
        &mut self.devices[index]
    }

    /// An id no forward, rule, peer or route uses yet.
    pub fn next_id(&self) -> u32 {
        let used = self
            .firewall
            .forwards
            .iter()
            .map(|f| f.id)
            .chain(self.firewall.rules.iter().map(|r| r.id))
            .chain(self.vpn.peers.iter().map(|p| p.id))
            .chain(self.routes.iter().map(|r| r.id));
        used.max().unwrap_or(0) + 1
    }
}

// ---- Live state -------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Internet,
    Home,
    Wifi,
    Guest,
    Vpn,
    #[default]
    Other,
}

/// One network interface of the machine.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub name: String,
    pub role: Role,
    pub up: bool,
    pub wireless: bool,
    /// Negotiated speed in Mb/s, when the port reports one.
    pub speed_mbit: Option<u32>,
    pub mac: String,
    /// Its first address with prefix, or empty.
    pub address: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Medium {
    Cable,
    Wifi2,
    Wifi5,
    Vpn,
    #[default]
    Unknown,
}

/// Bytes from and to the internet over some stretch of time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Used {
    pub down: u64,
    pub up: u64,
}

impl Used {
    pub fn total(self) -> u64 {
        self.down + self.up
    }
}

impl std::ops::AddAssign for Used {
    fn add_assign(&mut self, other: Used) {
        self.down += other.down;
        self.up += other.up;
    }
}

/// Something on the network.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub mac: String,
    /// The name the person gave it, else what it calls itself, else its maker.
    pub name: String,
    /// True when the person named it.
    pub named: bool,
    /// What it calls itself when asking for an address.
    pub hostname: String,
    pub vendor: String,
    /// A guess at what it is, as an icon name: "phone", "laptop", "tv",
    /// "printer", "camera", "speaker", "console", "server" or "chip".
    pub kind: String,
    pub ip: String,
    pub online: bool,
    pub medium: Medium,
    pub signal_dbm: Option<i32>,
    /// Bytes per second right now.
    pub down: f64,
    pub up: f64,
    /// Since midnight.
    #[serde(default, deserialize_with = "used_or_total")]
    pub today: Used,
    /// Since the billing period began.
    #[serde(default)]
    pub period: Used,
    pub first_seen: u64,
    pub last_seen: u64,
    /// Joined and not looked at yet.
    pub is_new: bool,
    /// What the router holds it to now, beyond its own rules.
    #[serde(default)]
    pub held: Held,
    /// Every hardware address it has used, the one in use now first. A
    /// phone with private addresses changes it; `mac` stays as it was.
    #[serde(default)]
    pub addresses: Vec<String>,
}

/// A device's internet, held back for the data budget or its bedtime.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Held {
    #[default]
    None,
    Slowed,
    /// No internet: its bedtime, or the data budget's block.
    Paused,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Internet {
    pub up: bool,
    pub address: String,
    pub gateway: String,
    /// Round trip to the internet, when a ping came back.
    pub latency_ms: Option<f32>,
    /// Pings lost in the last hour, 0 to 100.
    pub loss: f32,
    /// Bytes per second.
    pub down: f64,
    pub up_rate: f64,
    /// Bytes since midnight.
    pub today_down: u64,
    pub today_up: u64,
    /// Bytes since the billing period began.
    #[serde(default)]
    pub period_down: u64,
    #[serde(default)]
    pub period_up: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DnsStats {
    /// Lookups since midnight.
    pub queries: u64,
    pub blocked: u64,
    /// Names on the blocklists.
    pub listed: u64,
    /// When the lists were last fetched, or 0.
    pub lists_updated: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FirewallStats {
    /// Packets from the internet dropped since midnight.
    pub dropped: u64,
    /// Connections being tracked now.
    pub connections: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PeerStatus {
    pub id: u32,
    /// Where it last connected from.
    pub endpoint: String,
    /// Seconds since the Unix epoch, or 0 if never.
    pub last_seen: u64,
    pub today: u64,
}

/// What the provider says about the allowance, entered by the person or
/// dropped in a file by a program that reads the provider's account page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reading {
    /// Bytes left in this period.
    pub remaining: u64,
    /// Bytes the period allows in all.
    pub total: u64,
    /// The day it renews, as `YYYY-MM-DD`, or empty when not known.
    pub renews_on: String,
    /// When the provider gave the figure, in Unix seconds; 0 for now.
    pub taken_at: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetState {
    #[default]
    Fine,
    /// Past the warning share of the allowance.
    Warn,
    /// Today has used more than its share of what is left.
    Pace,
    /// The allowance is used up.
    Spent,
}

/// Where the data budget stands.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BudgetStatus {
    /// Bytes the period allows.
    pub allowance: u64,
    /// Bytes used this period.
    pub used: u64,
    /// When the period began and when it renews: local midnights, in Unix seconds.
    pub period_start: u64,
    pub renews: u64,
    /// Bytes used today, and what today may use to make the rest last.
    pub today_used: u64,
    pub today_share: u64,
    /// Today has used its share, the warning about a heavy day is on, and
    /// the allowance is not used up. It holds until midnight.
    pub heavy_day: bool,
    pub state: BudgetState,
    /// The provider's own figure, while it is the one in use.
    pub reading: Option<Reading>,
    /// Both counts side by side, once the provider gave two figures.
    #[serde(default)]
    pub compared: Option<Compared>,
    /// Devices are held back now.
    pub holding: bool,
    /// Someone asked for full speed until midnight.
    pub released: bool,
    /// Beacon's own login to the provider, while one is set up.
    pub login: Option<LoginStatus>,
}

/// What the provider and Beacon each counted between two of the provider's
/// figures, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Compared {
    /// When the provider took the two, in Unix seconds.
    pub from: u64,
    pub to: u64,
    pub provider: u64,
    pub beacon: u64,
}

/// How Beacon's login to the provider's account is going.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoginStatus {
    /// When Beacon last logged in, or tried to, in Unix seconds; 0 for never.
    pub attempted_at: u64,
    /// When the provider last gave a figure that is now in use; 0 for never.
    pub fetched_at: u64,
    /// Why the last try failed, in words; empty when it worked.
    pub problem: String,
    /// When Beacon will try next, in Unix seconds; 0 while it waits for the
    /// login to be changed.
    pub next_at: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelState {
    #[default]
    Off,
    /// Started, and nothing has come back yet.
    Connecting,
    Up,
    Down,
}

/// How the remote server is doing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TunnelStatus {
    pub state: TunnelState,
    /// How long a lookup through it takes.
    pub latency_ms: Option<f32>,
}

/// Everything the page shows, sampled at one moment.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub host: String,
    pub uptime_secs: u64,
    pub internet: Internet,
    pub links: Vec<Link>,
    pub devices: Vec<Device>,
    pub dns: DnsStats,
    pub firewall: FirewallStats,
    pub peers: Vec<PeerStatus>,
    #[serde(default)]
    pub tunnel: TunnelStatus,
    /// Connections disguised since that was switched on; `None` while it
    /// does not run.
    #[serde(default)]
    pub disguised: Option<u64>,
    /// Problems that are true right now, worst first, dismissed ones too.
    pub alerts: Vec<Alert>,
    /// `None` while the data budget is off.
    #[serde(default)]
    pub budget: Option<BudgetStatus>,
}

impl Snapshot {
    /// The problems nobody has dismissed, worst first.
    pub fn open_alerts(&self) -> impl Iterator<Item = &Alert> {
        self.alerts.iter().filter(|alert| !alert.dismissed)
    }

    /// Whether this problem is current, dismissed or not.
    pub fn has_alert(&self, key: &str) -> bool {
        self.alerts.iter().any(|alert| alert.key == key)
    }
}

/// Where the draft stands against what is running.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Staged {
    /// What the router is doing now.
    pub applied: Config,
    /// What the person has asked for; equal to `applied` when nothing waits.
    pub draft: Config,
    /// The differences, one line each, in words.
    pub changes: Vec<String>,
    /// Applied but not kept: seconds until the old settings come back.
    pub confirm: Option<u32>,
}

/// A program the router leans on.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    /// What stops working without it.
    pub needed_for: String,
    pub found: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HistoryPoint {
    pub time: u64,
    /// Megabits per second.
    pub down: f32,
    pub up: f32,
    pub latency_ms: Option<f32>,
    pub devices: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Revision {
    pub id: u64,
    pub time: u64,
    /// What changed, in words.
    pub note: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Lookup {
    pub time: u64,
    /// The device that asked: its name, else its address.
    pub client: String,
    pub name: String,
    pub blocked: bool,
}

/// A generated system file the person can read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    Nftables,
    Dnsmasq,
    Hostapd,
    Networkd,
    Wireguard,
    Tunnel,
    /// The whole configuration as JSON, for keeping a copy.
    Export,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Probe {
    Ping,
    Trace,
    Lookup,
}

/// Beacon's own updates.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    /// The version running now.
    pub current: String,
    /// The newest release, once a check found one newer than this.
    pub latest: Option<String>,
    /// It is downloaded and its checksum matched.
    pub ready: bool,
    /// This Beacon can replace itself: the installer set it up.
    pub can_install: bool,
    /// How the last check or install went, in words. Empty before the first.
    pub text: String,
}

// ---- Messages ---------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    /// First message on every connection.
    Hello {
        version: u32,
        /// True when the network is simulated and nothing real is touched.
        demo: bool,
        events: Vec<Event>,
        jobs: Vec<Job>,
        notify_url: String,
        tools: Vec<Tool>,
        /// Beacon's own version, so a page left open over an update can tell.
        #[serde(default)]
        beacon: String,
    },
    Snapshot(Snapshot),
    Staged(Staged),
    Event(Event),
    /// A command could not be carried out.
    Error {
        text: String,
    },
    /// Something worked and is worth a word.
    Notice {
        text: String,
    },
    Job {
        id: u64,
        title: String,
        state: JobState,
        line: Option<String>,
    },
    History {
        range: Range,
        points: Vec<HistoryPoint>,
    },
    File {
        kind: FileKind,
        name: String,
        text: String,
    },
    Revisions {
        list: Vec<Revision>,
    },
    Lookups {
        list: Vec<Lookup>,
    },
    /// A VPN peer was added to the draft. Its key exists only in this
    /// message: the device must take the settings now.
    PeerAdded {
        name: String,
        /// The WireGuard file for the device.
        config: String,
        /// The same as a QR code, as SVG markup.
        qr_svg: String,
    },
    Settings {
        notify_url: String,
    },
    /// Beacon's own version and what is known of a newer one.
    Release(Release),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    /// Replace the draft. Refused, with the reason, if it is not valid.
    SetDraft {
        config: Box<Config>,
    },
    /// Throw the draft away.
    Discard,
    /// Put the draft on the system. It must then be kept within a minute.
    Apply,
    /// Keep what was just applied.
    Keep,
    /// Go back to the settings from before the last apply.
    Revert,
    RenameDevice {
        mac: String,
        name: String,
    },
    /// The person has seen this new device.
    SeenDevice {
        mac: String,
    },
    /// Put these problems, by key, out of sight. For a new device it is the
    /// same as having seen it.
    DismissAlerts {
        keys: Vec<String>,
    },
    /// Show dismissed problems again.
    RestoreAlerts {
        keys: Vec<String>,
    },
    /// Forget a device that is away.
    ForgetDevice {
        mac: String,
    },
    /// Send a wake-on-LAN packet.
    Wake {
        mac: String,
    },
    AddPeer {
        name: String,
    },
    /// Fill the remote server's details in from a link.
    TunnelLink {
        link: String,
    },
    /// Try the draft's remote server without applying anything.
    TestTunnel,
    /// Find a way past the filter to this site, and put it in the draft.
    FindDisguise {
        site: String,
    },
    Diagnose {
        probe: Probe,
        target: String,
    },
    History {
        range: Range,
    },
    /// Show a generated file, from the draft or from what is applied.
    ShowFile {
        kind: FileKind,
        draft: bool,
    },
    Revisions,
    /// Load an earlier configuration into the draft.
    Restore {
        id: u64,
    },
    /// Load a configuration exported earlier into the draft.
    Import {
        json: String,
    },
    Lookups,
    /// Fetch the blocklists again now.
    UpdateLists,
    SetNotify {
        url: String,
    },
    TestNotify,
    /// Use the provider's figure for the data budget.
    SetReading {
        reading: Reading,
    },
    /// Go back to Beacon's own count.
    ClearReading,
    /// Lift the data budget's holds until midnight.
    ReleaseBudget,
    /// Log in to the provider and take its figure now, unless Beacon did
    /// so a short while ago.
    FetchReading,
    /// What is known of a newer Beacon. Contacts nobody.
    Release,
    /// Look for a newer Beacon now, and download it.
    CheckRelease,
    /// Install the one downloaded, and restart into it.
    InstallRelease,
}

/// `Device::today` was one number before it was split into down and up. A
/// page served ahead of its server would otherwise drop every snapshot; the
/// old total is kept, as if all of it were downloads.
fn used_or_total<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Used, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        Split(Used),
        Total(u64),
    }
    Ok(match Either::deserialize(from)? {
        Either::Split(used) => used,
        Either::Total(down) => Used { down, up: 0 },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_addresses_are_told_by_their_locally_administered_bit() {
        assert!(is_private_mac("da:a1:19:00:00:01"));
        assert!(is_private_mac("02:00:00:00:00:01"));
        assert!(is_private_mac("FE:00:00:00:00:01"));
        assert!(!is_private_mac("a8:23:fe:91:0c:5e"));
        assert!(!is_private_mac("00:11:22:33:44:55"));
        assert!(!is_private_mac(""));
    }

    #[test]
    fn a_device_from_an_older_server_still_loads() {
        let device: Device = serde_json::from_str(
            r#"{"mac":"aa:bb:cc:00:11:22","name":"TV","named":false,"hostname":"","vendor":"","kind":"tv","ip":"","online":false,"medium":"unknown","signal_dbm":null,"down":0,"up":0,"first_seen":0,"last_seen":0,"is_new":false}"#,
        )
        .unwrap();
        assert!(device.addresses.is_empty());
    }

    #[test]
    fn a_config_from_an_older_version_still_loads() {
        // Fields that did not exist yet take their defaults.
        let config: Config = serde_json::from_str(r#"{"wan":{"iface":"eth0"}}"#).unwrap();
        assert_eq!(config.wan.iface, "eth0");
        assert_eq!(config.wan.mtu, 1500);
        assert_eq!(config.lan.address, "192.168.1.1");
        assert!(config.dhcp.enabled);
        assert_eq!(config.budget, Budget::default());
        assert!(!config.budget.enabled && config.budget.reset_day == 1);
        // A budget from before the provider login has none.
        let config: Config =
            serde_json::from_str(r#"{"budget":{"enabled":true,"allowance_gb":150}}"#).unwrap();
        assert_eq!(config.budget.allowance_gb, 150);
        assert_eq!(config.budget.provider, ProviderLogin::default());
        assert_eq!(config.budget.provider.kind, ProviderKind::None);
    }

    #[test]
    fn a_snapshot_from_an_older_server_still_loads() {
        // Before the data budget: no budget, no period, and a device's use
        // today as one number.
        let json = r#"{"host":"router","uptime_secs":5,
            "internet":{"up":true,"address":"","gateway":"","latency_ms":null,"loss":0.0,
                "down":0.0,"up_rate":0.0,"today_down":10,"today_up":2},
            "links":[],"devices":[{"mac":"aa:bb:cc:00:11:22","name":"tv","named":false,
                "hostname":"tv","vendor":"","kind":"tv","ip":"","online":true,"medium":"cable",
                "signal_dbm":null,"down":0.0,"up":0.0,"today":1234,"first_seen":0,
                "last_seen":0,"is_new":false}],
            "dns":{"queries":0,"blocked":0,"listed":0,"lists_updated":0},
            "firewall":{"dropped":0,"connections":0},"peers":[],"alerts":[]}"#;
        let snapshot: Snapshot = serde_json::from_str(json).unwrap();
        assert_eq!(snapshot.internet.today_down, 10);
        assert_eq!(snapshot.internet.period_down, 0);
        assert_eq!(snapshot.devices[0].today.total(), 1234);
        assert!(snapshot.budget.is_none());
        // And today's shape goes round.
        let mut snapshot = snapshot;
        snapshot.devices[0].today = Used { down: 5, up: 1 };
        let back: Snapshot =
            serde_json::from_str(&serde_json::to_string(&snapshot).unwrap()).unwrap();
        assert_eq!(back.devices[0].today.total(), 6);
    }

    #[test]
    fn ids_do_not_collide_across_kinds() {
        let mut config = Config::default();
        config.firewall.forwards.push(Forward {
            id: 4,
            ..Forward::default()
        });
        config.routes.push(Route {
            id: 7,
            ..Route::default()
        });
        assert_eq!(config.next_id(), 8);
    }

    #[test]
    fn device_rules_are_made_on_demand() {
        let mut config = Config::default();
        config.rule_mut("aa:bb:cc:dd:ee:ff").blocked = true;
        config.rule_mut("aa:bb:cc:dd:ee:ff").limit_mbit = 5;
        assert_eq!(config.devices.len(), 1);
        assert!(!config.devices[0].is_empty());
        assert!(DeviceRule::new("x").is_empty());
    }
}
