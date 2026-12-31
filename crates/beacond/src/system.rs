//! The machine underneath: either the real one, changed through
//! systemd-networkd, nftables and the programs Beacon runs, or a simulated
//! one for trying Beacon out.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use beacon_proto::net::{
    Band, Config, Disguise, Link, Medium, Probe, Tool, GUEST_BRIDGE, LAN_BRIDGE, TunnelKind, TUNNEL_IFACE, VPN_IFACE,
};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

use crate::demo::Demo;
use crate::disguise;
use crate::observe::{self, Host, Observed};
use crate::render::{self, Enforced, Rendered, DOWN_IFACE, METER_TABLE, TABLE};
use crate::wrap::Wrap;
use crate::{shape, tunnel};

/// Where systemd-networkd reads units that last until the next boot. Using
/// it means removing Beacon and rebooting gives the machine back untouched.
const NETWORKD_DIR: &str = "/run/systemd/network";
const UNIT_PREFIX: &str = "10-beacon-";

pub(crate) fn read_bridge_mac(iface: &str) -> Option<String> {
    let out = std::process::Command::new("ip")
        .args(["-j", "link", "show", "dev", iface])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let items: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let raw = items.get(0)?.get("address")?.as_str()?;
    let mac = crate::validate::mac_norm(raw)?;
    (mac != "00:00:00:00:00:00").then_some(mac)
}

pub enum System {
    Real(Real),
    Demo(Demo),
}

impl System {
    pub fn is_demo(&self) -> bool {
        matches!(self, System::Demo(_))
    }

    pub async fn observe(&self, config: &Config) -> Observed {
        match self {
            System::Real(real) => real.observe(config).await,
            System::Demo(demo) => demo.observe(config),
        }
    }

    /// Makes the system match `config`. Returns what was done, line by line.
    pub async fn apply(&self, config: &Config) -> Result<Vec<String>, String> {
        match self {
            System::Real(real) => real.apply(config).await,
            System::Demo(demo) => Ok(demo.apply(config)),
        }
    }

    /// Replaces the devices held back for now: paused and slowed. True when
    /// the main table took them: the pauses and upload limits. The meter's
    /// half, download slowing, may still have failed; the meter alert says
    /// when the meter is missing.
    pub async fn set_enforced(&self, enforced: &Enforced) -> bool {
        match self {
            System::Real(real) => real.set_enforced(enforced).await,
            System::Demo(demo) => {
                demo.set_enforced(enforced);
                true
            }
        }
    }

    /// Round trip to `target` in milliseconds, if a ping came back.
    pub async fn ping(&self, target: &str) -> Option<f32> {
        match self {
            System::Real(_) => {
                let out = output("ping", &["-n", "-c", "1", "-W", "1", target])
                    .await
                    .ok()?;
                observe::parse_ping(&out)
            }
            System::Demo(demo) => demo.ping(),
        }
    }

    /// Restarts the DNS server so it reads a new blocklist.
    pub async fn reload_dns(&self) {
        if let System::Real(real) = self {
            real.children.lock().await.dnsmasq.stop().await;
            real.supervise().await;
        }
    }

    /// Restarts any program of ours that has died. Returns their names.
    pub async fn supervise(&self) -> Vec<&'static str> {
        match self {
            System::Real(real) => {
                real.shape().await;
                real.steer().await;
                real.supervise().await
            }
            System::Demo(_) => Vec::new(),
        }
    }

    /// Programs of ours that stop again soon after each start.
    pub async fn failing(&self) -> Vec<&'static str> {
        match self {
            System::Real(real) => real.failing().await,
            System::Demo(_) => Vec::new(),
        }
    }

    /// Sends a lookup through the remote server and times it.
    pub async fn probe_tunnel(&self) -> Option<f32> {
        match self {
            System::Real(_) => tunnel::probe().await,
            System::Demo(demo) => demo.ping().map(|ms| ms + 137.0),
        }
    }

    /// Connections disguised so far, while that runs.
    pub async fn disguised(&self, config: &Config) -> Option<u64> {
        match self {
            System::Real(real) => {
                let children = real.children.lock().await;
                let running = children.disguise.as_ref().filter(|d| d.alive());
                running.map(disguise::Running::done)
            }
            System::Demo(_) => config.disguise.enabled.then_some(1284),
        }
    }

    /// Lets traffic meant for the remote server out the normal way, or
    /// stops that again. True when something changed.
    pub async fn bypass_tunnel(&self, config: &Config, bypass: bool) -> Result<bool, String> {
        match self {
            System::Real(real) => real.bypass_tunnel(config, bypass).await,
            System::Demo(_) => Ok(false),
        }
    }

    /// Whether it may change the network at all.
    pub fn can_apply(&self) -> bool {
        match self {
            System::Real(real) => real.root,
            System::Demo(_) => true,
        }
    }

    pub fn tools(&self) -> Vec<Tool> {
        let demo = self.is_demo();
        TOOLS
            .iter()
            .map(|(name, needed_for)| Tool {
                name: (*name).to_owned(),
                needed_for: (*needed_for).to_owned(),
                found: demo || find(name).is_some(),
            })
            .collect()
    }

    /// The command a diagnostic runs.
    pub fn probe(&self, probe: Probe, target: &str) -> Command {
        if self.is_demo() {
            let script = match probe {
                Probe::Ping => format!("for i in 1 2 3 4; do echo \"64 bytes from {target}: icmp_seq=$i ttl=57 time=1$i.2 ms\"; sleep 0.3; done; echo; echo \"4 packets transmitted, 4 received, 0% packet loss\""),
                Probe::Trace => format!("echo \" 1  192.168.1.1  0.4 ms\"; sleep 0.3; echo \" 2  10.20.0.1  3.1 ms\"; sleep 0.3; echo \" 3  {target}  12.2 ms\""),
                Probe::Lookup => format!("echo \"93.184.215.14  {target}\""),
            };
            let mut command = Command::new("sh");
            command.args(["-c", &script]);
            return command;
        }
        let (program, args): (&str, Vec<&str>) = match probe {
            Probe::Ping => ("ping", vec!["-n", "-c", "5", target]),
            Probe::Trace if find("traceroute").is_some() => ("traceroute", vec!["-n", target]),
            Probe::Trace => ("tracepath", vec!["-n", target]),
            Probe::Lookup => ("getent", vec!["ahosts", target]),
        };
        let mut command = Command::new(program);
        command.args(args);
        command
    }
}

const TOOLS: [(&str, &str); 8] = [
    ("networkctl", "setting up network ports (systemd-networkd)"),
    ("nft", "the firewall and sharing the internet connection"),
    ("dnsmasq", "handing out addresses, DNS and blocking"),
    ("hostapd", "Wi-Fi"),
    ("iw", "listing Wi-Fi devices and their signal"),
    ("wg", "showing which VPN devices are connected"),
    ("tc", "fair sharing"),
    ("sing-box", "the remote server"),
];

/// The full path of a program on `PATH`.
pub fn find(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .chain([PathBuf::from("/usr/sbin"), PathBuf::from("/sbin")])
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// Runs a program and returns what it printed, or why it failed.
pub async fn output(program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(find(program).unwrap_or_else(|| program.into()))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!("{program} {}: {}", args.join(" "), err.trim()))
    }
}

/// A program Beacon keeps running, and the settings it was started with.
#[derive(Default)]
struct Service {
    child: Option<Child>,
    /// What to start: program and arguments. Empty when it should not run.
    wanted: Vec<String>,
    /// The settings file's text, to tell whether a restart is needed.
    settings: String,
    pace: Pace,
}

/// When something of ours was started, and how it has kept running.
#[derive(Default)]
struct Pace {
    started: Option<Instant>,
    /// How many times in a row it stopped soon after it was started.
    quick_stops: usize,
    /// How many times it stopped by itself since it last ran for [`WELL`].
    stops: usize,
    /// Not to be started again before this.
    not_before: Option<Instant>,
}

/// A program that stops sooner than this did not really start.
const SOON: Duration = Duration::from_secs(30);
/// One that runs for this long does so well.
const WELL: Duration = Duration::from_secs(600);
/// Seconds to wait before starting a program again that keeps stopping.
const WAITS: [u64; 5] = [0, 5, 15, 60, 300];
/// Stops without running well that make it a problem to show.
const FAILING_AFTER: usize = 3;

impl Pace {
    fn lived(&self, now: Instant) -> Duration {
        self.started.map_or(SOON, |at| now.saturating_duration_since(at))
    }

    /// Takes note that it was started.
    fn starts(&mut self, now: Instant) {
        (self.started, self.not_before) = (Some(now), None);
    }

    /// Takes note that it is still running.
    fn runs(&mut self, now: Instant) {
        let lived = self.lived(now);
        if lived >= SOON {
            self.quick_stops = 0;
        }
        if lived >= WELL {
            self.stops = 0;
        }
    }

    /// Takes note that it stopped by itself.
    fn stopped(&mut self, now: Instant) {
        self.runs(now);
        self.stops += 1;
        if self.lived(now) < SOON {
            self.quick_stops += 1;
        }
        let wait = WAITS[self.quick_stops.min(WAITS.len() - 1)];
        self.not_before = Some(now + Duration::from_secs(wait));
    }

    fn must_wait(&self, now: Instant) -> bool {
        self.not_before.is_some_and(|at| at > now)
    }

    /// Whether it keeps stopping: an alert, not news every time.
    fn failing(&self) -> bool {
        self.stops >= FAILING_AFTER
    }
}

impl Service {
    /// Asks it to stop, and makes it after a few seconds. pppd in particular
    /// has to say goodbye: a provider that still sees the old session can
    /// refuse a new one for minutes.
    async fn stop(&mut self) {
        self.pace.not_before = None;
        let Some(mut child) = self.child.take() else {
            return;
        };
        if let Some(pid) = child.id() {
            // SAFETY: plain system call. The child has not been waited for,
            // so the number is still its own.
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
        }
        if tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
        }
    }

    fn running(&mut self) -> bool {
        match &mut self.child {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// Starts it if it should run and does not. True when it was started.
    fn ensure(&mut self) -> Result<bool, String> {
        if self.wanted.is_empty() {
            return Ok(false);
        }
        let now = Instant::now();
        if self.running() {
            self.pace.runs(now);
            return Ok(false);
        }
        if self.child.take().is_some() {
            self.pace.stopped(now);
        }
        if self.pace.must_wait(now) {
            return Ok(false);
        }
        let program = find(&self.wanted[0]).ok_or_else(|| {
            format!(
                "{} is not installed. Install it, then apply again.",
                self.wanted[0]
            )
        })?;
        let child = Command::new(program)
            .args(&self.wanted[1..])
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", self.wanted[0]))?;
        self.child = Some(child);
        self.pace.starts(now);
        Ok(true)
    }

    /// Sets what should run. Restarts only when something changed.
    async fn want(&mut self, wanted: Vec<String>, settings: String) -> Result<bool, String> {
        if wanted != self.wanted || settings != self.settings {
            self.stop().await;
            self.wanted = wanted;
            self.settings = settings;
            self.pace = Pace::default();
        }
        self.ensure()
    }
}

#[derive(Default)]
struct Children {
    dnsmasq: Service,
    hostapd: Service,
    pppd: Service,
    sing_box: Service,
    /// TLS around what sing-box says, for SSH over TLS.
    wrap: Option<Wrap>,
    disguise: Option<disguise::Running>,
    /// What it should run with; `None` when it should not.
    disguise_wanted: Option<Disguise>,
    disguise_pace: Pace,
    /// Traffic for the remote server goes out the normal way for now.
    bypassed: bool,
    /// The number of the tunnel's port when it was last given its route.
    steered: Option<u32>,
    /// The queues to have on the ports, and the number of the interface each
    /// was last put on: ppp0 is a new one after every reconnect.
    tc: Vec<Vec<String>>,
    shaped: HashMap<String, u32>,
    /// The modem's port, when `tc` is what `shape` puts there as one.
    shared_port: Option<String>,
    /// Whether programs an earlier beacond left running were looked for.
    cleared: bool,
}

impl Children {
    /// Takes note of the interfaces the shared subnet's queues are on.
    fn note_shared(&mut self) {
        for dev in self
            .shared_port
            .iter()
            .map(String::as_str)
            .chain([DOWN_IFACE])
        {
            match ifindex(dev) {
                Some(index) => self.shaped.insert(dev.to_owned(), index),
                None => self.shaped.remove(dev),
            };
        }
    }

    /// Starts the disguise if it should run and does not, and gives it its
    /// settings. True when it was started.
    fn disguise(&mut self) -> Result<bool, String> {
        let Some(wanted) = &self.disguise_wanted else {
            return Ok(false);
        };
        let now = Instant::now();
        if let Some(running) = self.disguise.as_ref().filter(|d| d.alive()) {
            running.set(wanted);
            self.disguise_pace.runs(now);
            return Ok(false);
        }
        // The old one has the queue until it is gone.
        if self.disguise.take().is_some() {
            self.disguise_pace.stopped(now);
        }
        if self.disguise_pace.must_wait(now) {
            return Ok(false);
        }
        self.disguise = Some(disguise::Running::start(wanted)?);
        self.disguise_pace.starts(now);
        Ok(true)
    }
}

/// The device a `tc` line is about.
fn tc_dev(line: &[String]) -> &str {
    let at = line.iter().position(|word| word == "dev");
    at.and_then(|i| line.get(i + 1)).map_or("", String::as_str)
}

/// The kernel's number for an interface, if it exists.
pub(crate) fn ifindex(dev: &str) -> Option<u32> {
    std::fs::read_to_string(format!("/sys/class/net/{dev}/ifindex"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Whether a command line is one of the programs Beacon runs, using a file
/// in its own folder `run`.
fn is_ours(cmdline: &[u8], run: &str) -> bool {
    let words: Vec<_> = cmdline
        .split(|b| *b == 0)
        .map(String::from_utf8_lossy)
        .collect();
    let program = words[0].rsplit('/').next().unwrap_or_default();
    matches!(program, "dnsmasq" | "hostapd" | "pppd" | "sing-box")
        && words[1..].iter().any(|word| {
            let file = word.rsplit('=').next().unwrap_or_default();
            file.strip_prefix(run).is_some_and(|rest| rest.starts_with('/'))
        })
}

/// Stops programs an earlier beacond started and did not live to stop. They
/// hold the ports and the card, so new ones could not run.
async fn clear_leftovers(run: &Path) {
    let run = run.to_string_lossy();
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<libc::pid_t>().ok())
        else {
            continue;
        };
        if std::fs::read(entry.path().join("cmdline")).is_ok_and(|line| is_ours(&line, &run)) {
            // SAFETY: plain system call.
            unsafe { libc::kill(pid, libc::SIGTERM) };
            found.push(entry.path());
        }
    }
    for _ in 0..50 {
        if !found.iter().any(|path| path.exists()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Whether this process may change the network.
pub fn is_root() -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self")
        .map(|m| m.uid() == 0)
        .unwrap_or(false)
}

pub struct Real {
    /// Beacon's own folder for generated files, leases and the DNS log.
    run: PathBuf,
    root: bool,
    children: Mutex<Children>,
    /// The ports as they were last listed.
    links: std::sync::Mutex<Vec<Link>>,
}

pub fn write(path: &Path, text: &str, secret: bool) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let describe = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
    std::fs::write(path, text).map_err(describe)?;
    let mode = if secret { 0o640 } else { 0o644 };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).map_err(describe)
}

impl Real {
    pub fn new(run: PathBuf) -> Real {
        Real {
            run,
            root: is_root(),
            children: Mutex::default(),
            links: Default::default(),
        }
    }

    pub fn is_root(&self) -> bool {
        self.root
    }

    async fn observe(&self, config: &Config) -> Observed {
        let mut seen = Observed::default();
        let listed = output("ip", &["-j", "addr"]).await;
        seen.links = {
            let mut last = self.links.lock().unwrap();
            // One failed look does not mean that every cable was pulled.
            if let Ok(json) = listed {
                *last = observe::parse_links(&json);
                // Not a port: downloads wait there for their turn.
                last.retain(|link| link.name != DOWN_IFACE);
            }
            last.clone()
        };
        for link in &mut seen.links {
            let sys = Path::new("/sys/class/net").join(&link.name);
            link.wireless = sys.join("wireless").exists() || sys.join("phy80211").exists();
            link.speed_mbit = std::fs::read_to_string(sys.join("speed"))
                .ok()
                .and_then(|s| s.trim().parse::<i64>().ok())
                .filter(|speed| *speed > 0)
                .map(|speed| speed as u32);
        }
        // The line as Beacon's rules count it. The port's own counters are
        // only a stand-in while they are not loaded: in a shared subnet the
        // internet port is the home bridge, which sees both sides.
        let counters = if self.root {
            output("nft", &["-j", "list", "counters", "table", "inet", TABLE])
                .await
                .map(|json| observe::parse_counters(&json))
                .unwrap_or_default()
        } else {
            HashMap::new()
        };
        if let (Some(down), Some(up)) = (counters.get("line_down"), counters.get("line_up")) {
            (seen.wan_rx, seen.wan_tx, seen.line_counted) = (down.1, up.1, true);
            // What the download queue drops, to slow the sender down, has
            // been over the line, and the provider counts it.
            if config.qos.enabled && config.wan.mode == beacon_proto::net::WanMode::Shared {
                if let Some(bytes) = shape::given().await {
                    (seen.wan_rx, seen.line_queued) = (bytes, true);
                }
            }
        } else {
            let counter = |dev: &str, name: &str| {
                std::fs::read_to_string(format!("/sys/class/net/{dev}/statistics/{name}"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(0)
            };
            let wan = render::wan_dev(config);
            if !wan.is_empty() {
                seen.wan_rx = counter(wan, "rx_bytes");
                seen.wan_tx = counter(wan, "tx_bytes");
            }
        }
        seen.dropped = counters.get("wan_dropped").map_or(0, |c| c.0);
        seen.connections = std::fs::read_to_string("/proc/sys/net/netfilter/nf_conntrack_count")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        if !render::active(config) {
            return seen;
        }

        // Devices: everything the kernel has heard from on the home side,
        // named from the leases, with Wi-Fi details from the access point.
        // Before Beacon takes ownership, dnsmasq may still use the system
        // lease file. Keep those real hostnames rather than guessing names
        // from MAC vendors. Beacon's own, current leases take precedence.
        let mut leases = Vec::new();
        for path in [
            PathBuf::from("/var/lib/misc/dnsmasq.leases"),
            PathBuf::from("/var/lib/dnsmasq/dnsmasq.leases"),
            self.run.join("leases"),
        ] {
            if let Ok(text) = std::fs::read_to_string(path) {
                leases.extend(observe::parse_leases(&text));
            }
        }
        let mut stations = HashMap::new();
        if config.wifi.enabled {
            for card in [config.wifi.iface.as_str(), render::GUEST_AP] {
                if let Ok(text) = output("iw", &["dev", card, "station", "dump"]).await {
                    stations.extend(observe::parse_stations(&text));
                }
            }
        }
        let wifi = match config.wifi.band {
            Band::G2 => Medium::Wifi2,
            Band::G5 => Medium::Wifi5,
        };
        // Each direction is `None` when it could not be read.
        let (mut down, mut up) = (None, None);
        if self.root {
            let set = |family, table, name| async move {
                let json = output("nft", &["-j", "list", "set", family, table, name]).await;
                json.ok().and_then(|json| observe::parse_acct(&json))
            };
            down = set("bridge", METER_TABLE, "acct_down").await;
            up = set("inet", TABLE, "acct_up").await;
            seen.metered = down.is_some();
            if config.vpn.enabled {
                if let Ok(text) = output("wg", &["show", VPN_IFACE, "dump"]).await {
                    seen.peers = observe::parse_wg(&text);
                }
            }
        }
        let neighbours = output("ip", &["-j", "-4", "neigh"])
            .await
            .unwrap_or_default();
        let neighbours = observe::parse_neigh(&neighbours);
        let mut hosts: HashMap<String, Host> = HashMap::new();
        // Devices on the home side: the bridges Beacon makes when it runs the
        // network, or, when it is only watching, the configured LAN ports as
        // they are (e.g. a raw `eno1` with no bridge yet).
        let on_home = |dev: &str| {
            dev == LAN_BRIDGE || dev == GUEST_BRIDGE || config.lan.ifaces.iter().any(|i| i == dev)
        };
        // A device the set does not list has counted nothing yet.
        let total = |set: &Option<HashMap<String, u64>>, mac: &str| {
            set.as_ref().map(|set| set.get(mac).copied().unwrap_or(0))
        };
        let near: Vec<_> = neighbours.iter().filter(|n| on_home(&n.dev)).collect();
        // Every address the kernel lists, so one a device left goes too.
        let mut known: Vec<String> = near.iter().map(|n| n.ip.clone()).collect();
        known.extend(leases.iter().map(|lease| lease.ip.clone()));
        for n in observe::current(&near, &leases) {
            let station = stations.get(&n.mac);
            let role = config.rule_for(&n.mac).map(|r| r.role).unwrap_or_default();
            let medium = match role {
                beacon_proto::net::DeviceRole::Wired
                | beacon_proto::net::DeviceRole::Ap
                | beacon_proto::net::DeviceRole::Modem => Medium::Cable,
                beacon_proto::net::DeviceRole::Wireless => Medium::Wifi2,
                beacon_proto::net::DeviceRole::Auto => {
                    if station.is_some() {
                        wifi
                    } else if config.wan.mode == beacon_proto::net::WanMode::Shared && !config.wifi.enabled {
                        if n.ip == config.wan.gateway {
                            Medium::Cable
                        } else {
                            Medium::Wifi2
                        }
                    } else {
                        Medium::Cable
                    }
                }
            };
            hosts.insert(
                n.mac.clone(),
                Host {
                    down_total: total(&down, &n.mac),
                    up_total: total(&up, &n.mac),
                    medium,
                    signal: station.copied().flatten(),
                    online: n.present,
                    mac: n.mac.clone(),
                    ip: n.ip.clone(),
                    ..Host::default()
                },
            );
        }
        for lease in leases {
            let host = hosts.entry(lease.mac.clone()).or_insert_with(|| Host {
                mac: lease.mac,
                ip: lease.ip.clone(),
                ..Host::default()
            });
            if !host.online {
                host.ip = lease.ip;
            }
            if !lease.name.is_empty() {
                host.hostname = lease.name;
            }
            host.client_id = lease.client_id;
        }
        // Speaking to each known address keeps the kernel's view fresh, so a
        // device that has left, or an address it no longer uses, is noticed.
        // Port 9 discards what it gets.
        if let Ok(socket) = std::net::UdpSocket::bind("0.0.0.0:0") {
            let _ = socket.set_nonblocking(true);
            for ip in &known {
                let _ = socket.send_to(&[0], (ip.as_str(), 9));
            }
        }
        seen.hosts = hosts.into_values().collect();
        seen
    }

    async fn apply(&self, config: &Config) -> Result<Vec<String>, String> {
        if !self.root {
            return Err("beacond is not running as root, so it cannot change the network. Run it with sudo, or as a system service.".into());
        }
        let mut log = Vec::new();
        let rendered = render::all(config, &self.run);
        let active = render::active(config);
        {
            let mut children = self.children.lock().await;
            if !children.cleared {
                clear_leftovers(&self.run).await;
                children.cleared = true;
            }
        }

        if active {
            // The firewall goes first, before the machine passes anything on.
            // It names ports, which need not exist yet, and rules that do not
            // load leave everything else untouched.
            let rules = self.run.join("beacon.nft");
            write(&rules, &rendered.nftables, false)?;
            let rules = rules.to_string_lossy();
            output("nft", &["-c", "-f", &rules]).await?;
            output("nft", &["-f", &rules]).await?;
            log.push(format!("nft -f {rules}"));
        }
        self.drop_changed_vpn(&rendered, &mut log).await;
        self.sync_units(&rendered, &mut log)?;
        if active {
            for knob in ["net/ipv4/ip_forward", "net/ipv6/conf/all/forwarding"] {
                let _ = std::fs::write(Path::new("/proc/sys").join(knob), "1");
            }
            if config.wan.mode == beacon_proto::net::WanMode::Shared {
                for knob in [
                    "net/ipv4/conf/all/send_redirects",
                    "net/ipv4/conf/default/send_redirects",
                    "net/ipv4/conf/br-lan/send_redirects",
                    "net/bridge/bridge-nf-call-iptables",
                    "net/bridge/bridge-nf-call-ip6tables",
                    "net/bridge/bridge-nf-call-arptables",
                ] {
                    let _ = std::fs::write(Path::new("/proc/sys").join(knob), "0");
                }
            }
            if self.run == Path::new("/var/lib/beacon/run") && Path::new("/etc/NetworkManager/conf.d").is_dir() {
                let mut ports = vec![config.wan.iface.clone()];
                ports.extend(config.lan.ifaces.iter().cloned());
                ports.retain(|p| !p.is_empty());
                let spec: Vec<String> = ports.iter().map(|p| format!("interface-name:{p}")).collect();
                let nm_conf = format!("[keyfile]\nunmanaged-devices={}\n", spec.join(";"));
                let _ = std::fs::write("/etc/NetworkManager/conf.d/90-beacon-router.conf", nm_conf);
                let _ = output("nmcli", &["general", "reload", "conf"]).await;
                for p in &ports {
                    let _ = output("nmcli", &["device", "set", p, "managed", "no"]).await;
                }
            }
        } else if self.run == Path::new("/var/lib/beacon/run") {
            let _ = std::fs::remove_file("/etc/NetworkManager/conf.d/90-beacon-router.conf");
            let _ = output("nmcli", &["general", "reload", "conf"]).await;
        }
        // systemd-networkd need not run on a machine set up another way, and
        // is only started for a network Beacon is to run. When it cannot be,
        // the reload says why.
        if active {
            let _ = output("systemctl", &["start", "systemd-networkd.service"]).await;
        }
        match output("networkctl", &["reload"]).await {
            Ok(_) => log.push("networkctl reload".into()),
            Err(message) if active => return Err(message),
            // Nor does it matter while there is nothing for it to run.
            Err(_) => {}
        }
        self.settle_ports(config, &mut log).await;

        if !active {
            // Not a router (any more): take our rules and programs away.
            let _ = output("nft", &["delete", "table", "inet", TABLE]).await;
            let _ = output("nft", &["delete", "table", "bridge", TABLE]).await;
            let _ = output("nft", &["delete", "table", "bridge", METER_TABLE]).await;
            let mut children = self.children.lock().await;
            let Children {
                dnsmasq,
                hostapd,
                pppd,
                sing_box,
                ..
            } = &mut *children;
            for service in [dnsmasq, hostapd, pppd, sing_box] {
                service.stop().await;
                service.wanted.clear();
                service.pace = Pace::default();
            }
            children.tc.clear();
            children.shaped.clear();
            children.shared_port = None;
            log.extend(shape::clear().await);
            children.steered = None;
            children.wrap = None;
            children.disguise = None;
            children.disguise_wanted = None;
            let _ = tunnel::steer(false, false).await;
            log.push("Nothing to run until an internet port and a home port are chosen.".into());
            return Ok(log);
        }

        // What is ours must exist before anything binds to it. In shared mode
        // the bridge also needs the MAC it was given.
        let mut ours = vec![LAN_BRIDGE];
        if render::guest_on(config) {
            ours.push(GUEST_BRIDGE);
        }
        if config.vpn.enabled {
            ours.push(VPN_IFACE);
        }
        let shared_mode = config.wan.mode == beacon_proto::net::WanMode::Shared;
        let mut bridge_mac = None;
        for step in 1..=50 {
            if ours.iter().all(|dev| ifindex(dev).is_some()) {
                bridge_mac = read_bridge_mac(LAN_BRIDGE);
                if !shared_mode || bridge_mac.is_some() {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            // A port that was just deleted may have been so after networkd
            // read the units.
            if step % 15 == 0 {
                let _ = output("networkctl", &["reload"]).await;
            }
        }
        if ifindex(LAN_BRIDGE).is_none() {
            return Err(format!("systemd-networkd did not make {LAN_BRIDGE}. Check that it is running: systemctl status systemd-networkd."));
        }

        // The firewall is on already. What names the bridge's own address is
        // loaded now that the bridge has one.
        if let Some(mac) = bridge_mac.as_deref() {
            let text = render::bridge_nat(config, mac);
            if !text.is_empty() {
                let file = self.run.join("bridge.nft");
                write(&file, &text, false)?;
                let file = file.to_string_lossy();
                // Check first: a file that does not parse must not half-load.
                output("nft", &["-c", "-f", &file]).await?;
                output("nft", &["-f", &file]).await?;
                log.push(format!("nft -f {file}"));
            }
        }
        // Counting and download limits must never take the firewall down:
        // a meter the kernel refuses is logged, and the meter alert says
        // downloads are neither counted nor limited.
        let meter = self.run.join("meter.nft");
        let loaded = match write(&meter, &rendered.meter, false) {
            Ok(()) => output("nft", &["-f", &meter.to_string_lossy()]).await,
            Err(message) => Err(message),
        };
        match loaded {
            Ok(_) => log.push(format!("nft -f {}", meter.display())),
            Err(message) => {
                beacon_kit::log!("the download meter was not loaded: {message}");
                // The meter of the earlier settings would go on counting by
                // their home networks. Without it, the count says it is missing.
                let _ = output("nft", &["delete", "table", "bridge", METER_TABLE]).await;
            }
        }
        if config.wan.mode == beacon_proto::net::WanMode::Shared {
            // `table bridge` / `meta ibrname` can autoload `br_netfilter`; disable
            // bridge-nf-call-* again after loading both tables so L2 bridged
            // traffic never hits `table inet beacon` or conntrack.
            for knob in [
                "net/bridge/bridge-nf-call-iptables",
                "net/bridge/bridge-nf-call-ip6tables",
                "net/bridge/bridge-nf-call-arptables",
            ] {
                let _ = std::fs::write(Path::new("/proc/sys").join(knob), "0");
            }
        } else {
            let _ = output("nft", &["delete", "table", "bridge", TABLE]).await;
        }
        if output("nft", &["list", "chain", "ip", "filter", "DOCKER-USER"])
            .await
            .is_ok()
        {
            let file = self.run.join("docker.nft");
            write(&file, &rendered.docker, false)?;
            output("nft", &["-f", &file.to_string_lossy()]).await?;
            let chain = output("nft", &["list", "chain", "ip", "filter", "DOCKER-USER"]).await?;
            if !chain.contains("jump BEACON") {
                output(
                    "nft",
                    &[
                        "insert",
                        "rule",
                        "ip",
                        "filter",
                        "DOCKER-USER",
                        "jump",
                        "BEACON",
                    ],
                )
                .await?;
            }
            log.push("Let home traffic past Docker's forwarding policy.".into());
        }

        let mut children = self.children.lock().await;
        let blocklist = self.run.join("blocklist.conf");
        if !blocklist.exists() {
            write(&blocklist, "", false)?;
        }
        children.bypassed = false;
        if self.start_dnsmasq(&mut children, &rendered.dnsmasq).await? {
            log.push("Started dnsmasq.".into());
        }
        match &rendered.hostapd {
            Some(text) => {
                let conf = self.run.join("hostapd.conf");
                write(&conf, text, true)?;
                let wanted = vec!["hostapd".to_owned(), conf.to_string_lossy().into_owned()];
                if children.hostapd.want(wanted, text.clone()).await? {
                    log.push("Started hostapd.".into());
                }
            }
            None => {
                children.hostapd.want(Vec::new(), String::new()).await?;
            }
        }
        match &rendered.pppd {
            Some(text) => {
                // In a file, since every user can read a command line.
                let conf = self.run.join("pppd.conf");
                write(&conf, text, true)?;
                let wanted = vec![
                    "pppd".to_owned(),
                    "file".to_owned(),
                    conf.to_string_lossy().into_owned(),
                ];
                if children.pppd.want(wanted, text.clone()).await? {
                    log.push("Started pppd.".into());
                }
            }
            None => {
                children.pppd.want(Vec::new(), String::new()).await?;
            }
        }
        match &rendered.tunnel {
            Some(text) => {
                let conf = self.run.join("sing-box.json");
                write(&conf, text, true)?;
                let conf = conf.to_string_lossy().into_owned();
                if find("sing-box").is_some() {
                    output("sing-box", &["--disable-color", "check", "-c", &conf]).await?;
                }
                let far = &config.tunnel;
                let same = |wrap: &Wrap| {
                    far.kind == TunnelKind::SshTls && wrap.is_for(&far.sni, &far.pin)
                };
                if !children.wrap.as_ref().is_some_and(same) {
                    if let Some(old) = children.wrap.take() {
                        old.stop().await;
                    }
                    children.wrap = tunnel::wrap(far).await?;
                }
                let wanted = ["sing-box", "--disable-color", "run", "-c", &conf];
                let wanted = wanted.map(str::to_owned).to_vec();
                if children.sing_box.want(wanted, text.clone()).await? {
                    log.push("Started sing-box.".into());
                }
            }
            None => {
                children.sing_box.want(Vec::new(), String::new()).await?;
                children.wrap = None;
                let _ = std::fs::remove_file(self.run.join("sing-box.json"));
                let _ = tunnel::steer(false, false).await;
            }
        }
        let disguise = config.disguise.enabled.then(|| config.disguise.clone());
        if children.disguise_wanted != disguise {
            children.disguise_wanted = disguise;
            children.disguise_pace = Pace::default();
        }
        if children.disguise_wanted.is_none() {
            children.disguise = None;
        } else {
            // The rules pick a connection's first packets, so the kernel
            // has to count them.
            let _ = std::fs::write("/proc/sys/net/netfilter/nf_conntrack_acct", "1");
            if children.disguise()? {
                log.push("Started the filter bypass.".into());
            }
        }
        // `steer` sends traffic there as soon as its port exists.
        children.steered = None;
        children.tc.clone_from(&rendered.tc);
        children.shaped.clear();
        children.shared_port = shared_mode.then(|| config.wan.iface.clone());
        if shared_mode {
            let (done, left) = shape::clear_whole_ports(self.whole_ports()).await;
            log.extend(done);
            self.note_whole_ports(&left);
            // Not there yet, such as a USB network card: `shape` does it then.
            let there = ifindex(&config.wan.iface).is_some();
            if rendered.tc.is_empty() || !there {
                log.extend(shape::clear().await);
            } else {
                log.extend(shape::set(&rendered.tc).await?);
                children.note_shared();
            }
        } else {
            log.extend(shape::clear().await);
            self.queue_whole_ports(&mut children, &rendered.tc, &mut log)
                .await?;
        }
        drop(children);
        // networkd's reload took our routing rules away.
        self.steer().await;
        Ok(log)
    }

    /// Sets the queues of every way of connecting but a shared subnet, where
    /// each has a port to itself.
    async fn queue_whole_ports(
        &self,
        children: &mut Children,
        lines: &[Vec<String>],
        log: &mut Vec<String>,
    ) -> Result<(), String> {
        for line in lines {
            // ppp0 is not there until the provider has answered. `shape` does
            // it then.
            let dev = tc_dev(line);
            let Some(index) = ifindex(dev) else {
                continue;
            };
            let args: Vec<&str> = line.iter().map(String::as_str).collect();
            match output("tc", &args).await {
                Ok(_) => {
                    children.shaped.insert(dev.to_owned(), index);
                    log.push(format!("tc {}", args.join(" ")));
                }
                // Removing a queue that is not there is fine.
                Err(_) if args.get(1) == Some(&"del") => {}
                Err(e) => return Err(e),
            }
            let mut ports = self.whole_ports();
            ports.retain(|port| port != dev);
            if args.get(1) != Some(&"del") {
                ports.push(dev.to_owned());
            }
            self.note_whole_ports(&ports);
        }
        Ok(())
    }

    /// The ports that [`Self::queue_whole_ports`] gave a queue, kept in a
    /// file: a shared subnet has to take them away, also after a restart.
    fn whole_ports(&self) -> Vec<String> {
        let list = std::fs::read_to_string(self.run.join("queues")).unwrap_or_default();
        list.lines().map(str::to_owned).collect()
    }

    fn note_whole_ports(&self, ports: &[String]) {
        let _ = std::fs::write(self.run.join("queues"), ports.join("\n"));
    }

    /// Writes dnsmasq's settings and starts it with them, if they are new.
    async fn start_dnsmasq(&self, children: &mut Children, text: &str) -> Result<bool, String> {
        let conf = self.run.join("dnsmasq.conf");
        write(&conf, text, false)?;
        let wanted = vec![
            "dnsmasq".to_owned(),
            "--keep-in-foreground".to_owned(),
            format!("--conf-file={}", conf.display()),
            format!("--pid-file={}", self.run.join("dnsmasq.pid").display()),
        ];
        children.dnsmasq.want(wanted, text.to_owned()).await
    }

    /// Keeps marked traffic going into the tunnel: its port is a new one
    /// each time sing-box starts, and others can take our rules away.
    async fn steer(&self) {
        let mut children = self.children.lock().await;
        if children.sing_box.wanted.is_empty() || children.bypassed {
            return;
        }
        let Some(index) = ifindex(TUNNEL_IFACE) else {
            children.steered = None;
            return;
        };
        let new = children.steered != Some(index);
        match tunnel::steer(true, new).await {
            Ok(()) => children.steered = Some(index),
            // Without its route, marked traffic is refused or goes the
            // normal way, as was chosen. Tried again in two seconds.
            Err(e) => beacon_kit::log!("{e}"),
        }
    }

    async fn bypass_tunnel(&self, config: &Config, bypass: bool) -> Result<bool, String> {
        let mut children = self.children.lock().await;
        if children.bypassed == bypass || children.sing_box.wanted.is_empty() {
            return Ok(false);
        }
        if bypass {
            tunnel::steer(false, false).await?;
        }
        children.bypassed = bypass;
        children.steered = None;
        let far = !bypass && tunnel::carries_dns(config);
        let text = render::dnsmasq(config, &self.run, far);
        self.start_dnsmasq(&mut children, &text).await?;
        drop(children);
        self.steer().await;
        Ok(true)
    }

    /// Puts the queues on a port that came, or came back, since they were
    /// last set: ppp0 when the provider reconnects, a USB network card.
    async fn shape(&self) {
        let mut children = self.children.lock().await;
        if let Some(port) = children.shared_port.clone() {
            let index = ifindex(&port);
            let new = index.is_some() && index != children.shaped.get(&port).copied();
            // Something took the download queue away, or switched it off.
            let queue = children.shaped.get(DOWN_IFACE).copied();
            let stuck = queue.is_some() && (queue != ifindex(DOWN_IFACE) || !shape::passes());
            if children.tc.is_empty() || !(new || stuck) {
                return;
            }
            if let Err(e) = shape::set(&children.tc).await {
                beacon_kit::log!("{e}");
            }
            // Also after a failure, or it would be tried every two seconds.
            children.note_shared();
            return;
        }
        for line in children.tc.clone() {
            let dev = tc_dev(&line);
            let index = ifindex(dev);
            if index.is_none() || index == children.shaped.get(dev).copied() {
                continue;
            }
            let args: Vec<&str> = line.iter().map(String::as_str).collect();
            if let Err(e) = output("tc", &args).await {
                if args.get(1) != Some(&"del") {
                    beacon_kit::log!("{e}");
                }
            }
            // Also after a failure, or it would be tried every two seconds.
            children.shaped.insert(dev.to_owned(), index.unwrap_or(0));
        }
    }

    /// Removes the VPN's port when its settings changed, so networkd makes
    /// it again with the new ones. A reload does not touch a port of this
    /// kind that exists, so a device added to the VPN could never connect.
    async fn drop_changed_vpn(&self, rendered: &Rendered, log: &mut Vec<String>) {
        let differs = rendered.networkd.iter().any(|(name, text)| {
            render::secret_file(name)
                && std::fs::read_to_string(Path::new(NETWORKD_DIR).join(name))
                    .is_ok_and(|old| old != *text)
        });
        if differs && ifindex(VPN_IFACE).is_some() {
            let _ = output("ip", &["link", "delete", VPN_IFACE]).await;
            log.push(format!("Removed {VPN_IFACE}, to make it again."));
        }
    }

    /// Makes every port this or the last configuration used take up its
    /// current settings, and removes interfaces of ours that are no longer
    /// wanted. A reload alone leaves a port as it was, which after going
    /// back would leave it in a bridge that should not exist any more.
    async fn settle_ports(&self, config: &Config, log: &mut Vec<String>) {
        let active = render::active(config);
        let ours = [
            (LAN_BRIDGE, active),
            (GUEST_BRIDGE, active && render::guest_on(config)),
            (VPN_IFACE, active && config.vpn.enabled),
        ];
        let exists = |dev: &str| Path::new("/sys/class/net").join(dev).exists();
        for (dev, wanted) in ours {
            if !wanted && exists(dev) {
                let _ = output("ip", &["link", "delete", dev]).await;
                log.push(format!("Removed {dev}."));
            }
        }
        let list = self.run.join("ports");
        let mut ports: Vec<String> = std::fs::read_to_string(&list)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        let mut now: Vec<String> = Vec::new();
        if active {
            now.push(config.wan.iface.clone());
            now.extend(config.lan.ifaces.iter().cloned());
        }
        for port in &now {
            if !ports.contains(port) {
                ports.push(port.clone());
            }
        }
        for port in ports
            .iter()
            .filter(|port| crate::validate::iface_ok(port) && exists(port))
        {
            // Fails for a port networkd does not manage; that is fine.
            let _ = output("networkctl", &["reconfigure", port]).await;
        }
        let _ = std::fs::write(&list, now.join("\n"));
    }

    /// Writes this configuration's networkd units and removes ours that it
    /// no longer has.
    fn sync_units(&self, rendered: &Rendered, log: &mut Vec<String>) -> Result<(), String> {
        let dir = Path::new(NETWORKD_DIR);
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {NETWORKD_DIR}: {e}"))?;
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let ours = name.starts_with(UNIT_PREFIX);
                if ours && !rendered.networkd.iter().any(|(wanted, _)| *wanted == name) {
                    let _ = std::fs::remove_file(entry.path());
                    log.push(format!("Removed {name}."));
                }
            }
        }
        for (name, text) in &rendered.networkd {
            let path = dir.join(name);
            let secret = render::secret_file(name);
            write(&path, text, secret)?;
            if secret {
                // networkd runs as its own user and must read the key.
                let _ = std::process::Command::new("chgrp")
                    .args(["systemd-network", &path.to_string_lossy()])
                    .status();
            }
        }
        log.push(format!(
            "Wrote {} units to {NETWORKD_DIR}.",
            rendered.networkd.len()
        ));
        Ok(())
    }

    async fn set_enforced(&self, enforced: &Enforced) -> bool {
        if !self.root {
            // Nothing can be held back; there is nothing to try again.
            return true;
        }
        let (main, meter) = render::enforced(enforced);
        let mut loaded = [false; 2];
        for (done, (name, script)) in loaded
            .iter_mut()
            .zip([("enforced.nft", main), ("enforced-meter.nft", meter)])
        {
            let file = self.run.join(name);
            *done = write(&file, &script, false).is_ok()
                && output("nft", &["-f", &file.to_string_lossy()])
                    .await
                    .is_ok();
        }
        loaded[0]
    }

    async fn supervise(&self) -> Vec<&'static str> {
        let mut children = self.children.lock().await;
        let mut restarted = Vec::new();
        // One that cannot start is seen on its page, which then has no count.
        if matches!(children.disguise(), Ok(true)) && !children.disguise_pace.failing() {
            restarted.push("The filter bypass");
        }
        let Children {
            dnsmasq,
            hostapd,
            pppd,
            sing_box,
            ..
        } = &mut *children;
        for (name, service) in [
            ("dnsmasq", dnsmasq),
            ("hostapd", hostapd),
            ("pppd", pppd),
            ("sing-box", sing_box),
        ] {
            if matches!(service.ensure(), Ok(true)) && !service.pace.failing() {
                restarted.push(name);
            }
        }
        restarted
    }

    async fn failing(&self) -> Vec<&'static str> {
        let children = self.children.lock().await;
        [
            ("dnsmasq", &children.dnsmasq.pace),
            ("hostapd", &children.hostapd.pace),
            ("pppd", &children.pppd.pace),
            ("sing-box", &children.sing_box.pace),
            ("The filter bypass", &children.disguise_pace),
        ]
        .into_iter()
        .filter(|(_, pace)| pace.failing())
        .map(|(name, _)| name)
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One run after another, each `lived` seconds long. Returns the seconds
    /// waited after each, and whether it then counted as failing.
    fn runs(pace: &mut Pace, now: &mut Instant, lived: &[u64]) -> Vec<(u64, bool)> {
        let mut seen = Vec::new();
        for lived in lived {
            pace.starts(*now);
            *now += Duration::from_secs(*lived);
            pace.stopped(*now);
            let wait = pace.not_before.unwrap() - *now;
            seen.push((wait.as_secs(), pace.failing()));
            *now += wait;
        }
        seen
    }

    #[test]
    fn a_program_that_keeps_stopping_is_started_less_and_less_often() {
        let (mut pace, mut now) = (Pace::default(), Instant::now());
        assert_eq!(
            runs(&mut pace, &mut now, &[1, 1, 1, 1, 1]),
            [(5, false), (15, false), (60, true), (300, true), (300, true)]
        );
        // One that ran for a while is started again at once.
        assert_eq!(runs(&mut pace, &mut now, &[3600]), [(0, false)]);
    }

    #[test]
    fn a_program_that_never_runs_for_long_is_a_problem() {
        // Each run is long enough to be started again at once.
        let (mut pace, mut now) = (Pace::default(), Instant::now());
        let seen = runs(&mut pace, &mut now, &[31, 31, 45, 200, 599]);
        assert_eq!(seen, [(0, false), (0, false), (0, true), (0, true), (0, true)]);
        // Running well ends that, also before it stops again.
        pace.starts(now);
        pace.runs(now + WELL);
        assert!(!pace.failing());
        // One stop now and then is only news.
        assert_eq!(runs(&mut pace, &mut now, &[700, 700, 700, 700]), [(0, false); 4]);
    }

    #[test]
    fn only_programs_on_our_own_files_are_ours() {
        let run = "/var/lib/beacon/run";
        let line = |words: &[&str]| words.join("\0").into_bytes();
        assert!(is_ours(
            &line(&["/usr/sbin/dnsmasq", "-k", "--conf-file=/var/lib/beacon/run/dnsmasq.conf"]),
            run
        ));
        assert!(is_ours(&line(&["hostapd", "/var/lib/beacon/run/hostapd.conf"]), run));
        for other in [
            line(&["dnsmasq", "--conf-file=/var/lib/libvirt/dnsmasq/default.conf"]),
            line(&["hostapd", "/var/lib/beacon/runner/hostapd.conf"]),
            line(&["cat", "/var/lib/beacon/run/dnsmasq.conf"]),
            Vec::new(),
        ] {
            assert!(!is_ours(&other, run));
        }
    }

    #[test]
    fn a_queue_knows_its_port() {
        let line = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(tc_dev(&line("qdisc replace dev ppp0 root cake")), "ppp0");
        assert_eq!(tc_dev(&line("qdisc show")), "");
    }
}
