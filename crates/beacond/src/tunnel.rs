//! The way out through a remote server: sing-box's settings, the links such
//! servers hand out, whether the server answers, and the routing that sends
//! marked traffic into the tunnel.
//!
//! The firewall marks what should go there (see `render`). A rule of ours
//! gives marked traffic a routing table with one way out, sing-box's port.
//! If that port goes away, the kernel falls back to the usual way out, and
//! there the firewall refuses marked traffic.

use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use beacon_proto::net::{Config, Fallback, Tunnel, TunnelKind, TunnelState, TUNNEL_IFACE};
use serde_json::{json, Value};
use base64::prelude::{Engine, BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD};
use tokio::net::UdpSocket;
use tokio::process::Command;

use crate::system::{find, output, write};
use crate::wrap::Wrap;

/// Carried by packets on their way to the remote server.
pub const MARK: &str = "0xbea";
const TABLE: &str = "3050";
/// Our two routing rules. The first lets more exact routes than the default
/// one win: the home network, Docker's, the person's own.
const NEAR_RULE: &str = "3050";
const FAR_RULE: &str = "3051";
/// Where sing-box answers lookups made through the server, on loopback.
pub const DNS_PORT: u16 = 5383;
const TEST_PORT: u16 = 5384;
/// For SSH over TLS, after the port for lookups: where `wrap` listens for
/// sing-box, and where sing-box listens for `wrap`.
const WRAP_AT: u16 = 2;
const LINE_AT: u16 = 4;
/// sing-box's end of the tunnel, out of a range nobody routes.
const ADDRESS: &str = "198.18.254.1/30";
/// Lookups without an answer, in a row, that make the server gone.
const GONE_AFTER: u32 = 3;
const ANSWER_WITHIN: Duration = Duration::from_secs(4);
/// How long a test may take to get through.
const TEST_FOR: Duration = Duration::from_secs(10);

// ---- sing-box ---------------------------------------------------------------

fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !(ip.is_private() || ip.is_loopback() || ip.is_link_local()),
        IpAddr::V6(ip) => !(ip.is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00),
    }
}

/// The first DNS server that can also be asked from elsewhere: not one on
/// the home network.
pub fn far_dns(config: &Config) -> Option<&str> {
    let public = |text: &&String| text.parse().is_ok_and(is_public);
    config.dns.upstream.iter().find(public).map(String::as_str)
}

/// Whether the home's lookups go through the server.
pub fn carries_dns(config: &Config) -> bool {
    config.tunnel.enabled && config.tunnel.dns && far_dns(config).is_some()
}

fn server_name(tunnel: &Tunnel) -> &str {
    if tunnel.sni.is_empty() {
        &tunnel.host
    } else {
        &tunnel.sni
    }
}

/// Whether the server is known by its key, and so takes any site name.
fn known_by_key(tunnel: &Tunnel) -> bool {
    matches!(tunnel.kind, TunnelKind::Trojan | TunnelKind::Websocket) && !tunnel.pin.is_empty()
}

/// The server, as a sing-box outbound.
fn outbound(tunnel: &Tunnel, dns_port: u16) -> Value {
    let mut out = json!({
        "tag": "server",
        "server": tunnel.host,
        "server_port": tunnel.port,
    });
    let mut tls = json!({ "enabled": true, "server_name": server_name(tunnel) });
    if known_by_key(tunnel) {
        // Checked in place of the name. Any other key is refused.
        tls["certificate_public_key_sha256"] = json!([tunnel.pin]);
        // Before 1.3 the certificate crosses the line in the open, and it
        // is not for the name that is shown.
        tls["min_version"] = "1.3".into();
        tls["utls"] = json!({ "enabled": true, "fingerprint": "chrome" });
    }
    match tunnel.kind {
        TunnelKind::Reality => {
            out["type"] = "vless".into();
            out["uuid"] = tunnel.id.as_str().into();
            if tunnel.vision {
                out["flow"] = "xtls-rprx-vision".into();
            }
            out["tls"] = tls;
            // REALITY only works with a browser's way of saying hello.
            out["tls"]["utls"] = json!({ "enabled": true, "fingerprint": "chrome" });
            out["tls"]["reality"] = json!({
                "enabled": true,
                "public_key": tunnel.public_key,
                "short_id": tunnel.short_id,
            });
        }
        TunnelKind::Websocket => {
            out["type"] = "vless".into();
            out["uuid"] = tunnel.id.as_str().into();
            out["tls"] = tls;
            let host = if tunnel.host_header.is_empty() {
                server_name(tunnel)
            } else {
                &tunnel.host_header
            };
            out["transport"] = json!({
                "type": "ws",
                "path": tunnel.path,
                "headers": { "Host": host },
            });
        }
        TunnelKind::Trojan => {
            out["type"] = "trojan".into();
            out["password"] = tunnel.password.as_str().into();
            out["tls"] = tls;
        }
        TunnelKind::Ssh | TunnelKind::SshTls => {
            out["type"] = "ssh".into();
            out["user"] = tunnel.user.as_str().into();
            out["host_key"] = json!([tunnel.host_key]);
            if tunnel.private_key.is_empty() {
                out["password"] = tunnel.password.as_str().into();
            } else {
                out["private_key"] = tunnel.private_key.as_str().into();
            }
            if tunnel.kind == TunnelKind::SshTls {
                out["server"] = "127.0.0.1".into();
                out["server_port"] = (dns_port + WRAP_AT).into();
            }
        }
    }
    out
}

fn sing_box(config: &Config, dns_port: u16, with_port: bool) -> String {
    let tunnel = &config.tunnel;
    let ssh = tunnel.kind.is_ssh();
    let near = &config.dns.upstream[0];
    let mut inbounds = vec![json!({
        "type": "direct",
        "tag": "names",
        "listen": "127.0.0.1",
        "listen_port": dns_port,
    })];
    if with_port {
        inbounds.push(json!({
            "type": "tun",
            "tag": "home",
            "interface_name": TUNNEL_IFACE,
            "address": [ADDRESS],
            "mtu": 1500,
            // Beacon does the routing.
            "auto_route": false,
            // In sing-box itself: the others need holes in the firewall.
            "stack": "gvisor",
        }));
    }
    let mut rules = vec![json!({ "inbound": "names", "action": "hijack-dns" })];
    if ssh {
        // SSH carries no UDP. Lookups are the one use of it that can be
        // turned into TCP here.
        rules.push(json!({ "port": 53, "action": "hijack-dns" }));
    }
    let mut outbounds = vec![outbound(tunnel, dns_port)];
    if tunnel.kind == TunnelKind::SshTls {
        // What comes back from `wrap` goes to the server as it is.
        inbounds.push(json!({
            "type": "direct",
            "tag": "line",
            "listen": "127.0.0.1",
            "listen_port": dns_port + LINE_AT,
            "network": "tcp",
            "override_address": tunnel.host,
            "override_port": tunnel.port,
        }));
        outbounds.push(json!({ "type": "direct", "tag": "out" }));
        rules.insert(0, json!({ "inbound": "line", "outbound": "out" }));
    }
    let settings = json!({
        "log": { "level": "warn" },
        "dns": {
            "servers": [
                {
                    "type": if ssh { "tcp" } else { "udp" },
                    "tag": "far",
                    "server": far_dns(config).unwrap_or("9.9.9.9"),
                    "detour": "server",
                },
                // Only for finding the server itself.
                { "type": "udp", "tag": "near", "server": near },
            ],
            "final": "far",
            // dnsmasq remembers; here an answer must prove the server works.
            "disable_cache": true,
        },
        "inbounds": inbounds,
        "outbounds": outbounds,
        "route": {
            "rules": rules,
            "final": "server",
            "default_domain_resolver": "near",
        },
    });
    serde_json::to_string_pretty(&settings).expect("JSON serialises") + "\n"
}

/// sing-box's settings file.
pub fn settings(config: &Config) -> String {
    sing_box(config, DNS_PORT, true)
}

/// Puts TLS around SSH for the sing-box that `settings` is for, when the
/// tunnel is of that kind.
pub async fn wrap(tunnel: &Tunnel) -> Result<Option<Wrap>, String> {
    wrap_for(tunnel, DNS_PORT).await
}

async fn wrap_for(tunnel: &Tunnel, dns_port: u16) -> Result<Option<Wrap>, String> {
    if tunnel.kind != TunnelKind::SshTls {
        return Ok(None);
    }
    let (port, to) = (dns_port + WRAP_AT, dns_port + LINE_AT);
    Wrap::start(port, to, &tunnel.sni, &tunnel.pin).await.map(Some)
}

/// `config` with nothing secret about the server in it.
pub fn without_secrets(config: &Config) -> Config {
    let mut config = config.clone();
    let tunnel = &mut config.tunnel;
    for secret in [
        &mut tunnel.id,
        &mut tunnel.password,
        &mut tunnel.private_key,
        &mut tunnel.short_id,
    ] {
        if !secret.is_empty() {
            *secret = "(hidden)".into();
        }
    }
    config
}

// ---- Links ------------------------------------------------------------------

/// Undoes `%20` and the like.
fn unescape(text: &str) -> Result<String, String> {
    let bad = || "That link is damaged: copy all of it again.".to_owned();
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let mut digit = || rest.next().and_then(|b| (b as char).to_digit(16));
        let (high, low) = (digit().ok_or_else(bad)?, digit().ok_or_else(bad)?);
        bytes.push((high * 16 + low) as u8);
    }
    String::from_utf8(bytes).map_err(|_| bad())
}

/// The private key file for an Ed25519 key, which a link carries as its 32
/// bytes in base64.
fn key_file(text: &str) -> Result<String, String> {
    // What comes before those bytes in a PKCS #8 file.
    const HEAD: [u8; 16] = [
        0x30, 0x2e, 2, 1, 0, 0x30, 5, 6, 3, 0x2b, 0x65, 0x70, 4, 0x22, 4, 0x20,
    ];
    let key = BASE64_URL_SAFE_NO_PAD
        .decode(text)
        .ok()
        .filter(|key| key.len() == 32)
        .ok_or("The key in that link is damaged: copy all of it again.")?;
    let body = BASE64_STANDARD.encode([&HEAD[..], &key].concat());
    Ok(format!("-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n"))
}

/// Fills `tunnel` in from a `vless://`, `trojan://` or `ssh://` link. Who
/// uses the server, and what happens without it, stays as it is.
pub fn read_link(tunnel: &Tunnel, link: &str) -> Result<Tunnel, String> {
    const KINDS: &str = "Paste a link that starts with vless://, trojan:// or ssh://.";
    let (scheme, rest) = link.trim().split_once("://").ok_or(KINDS)?;
    if !matches!(scheme, "vless" | "trojan" | "ssh") {
        return Err(KINDS.into());
    }
    let (rest, name) = rest.split_once('#').unwrap_or((rest, ""));
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (login, place) = rest
        .rsplit_once('@')
        .ok_or("That link has no login in it. Copy all of it again.")?;
    let place = place.trim_end_matches('/');
    let (host, port) = match place.rsplit_once(':') {
        // An IPv6 address without a port ends in "]".
        Some((host, port)) if !port.ends_with(']') => (
            host,
            port.parse()
                .map_err(|_| "The port in that link is not a number.")?,
        ),
        _ if scheme == "ssh" => (place, 22),
        _ => (place, 443),
    };
    let mut asked = std::collections::HashMap::new();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        asked.insert(key, unescape(value)?);
    }
    let mut take = |key: &str| asked.remove(key).unwrap_or_default();
    let mut new = Tunnel {
        name: unescape(name)?.trim().to_owned(),
        host: host.trim_matches(['[', ']']).to_owned(),
        port,
        enabled: tunnel.enabled,
        who: tunnel.who,
        guests: tunnel.guests,
        fallback: tunnel.fallback,
        dns: tunnel.dns,
        ..Tunnel::default()
    };
    let (transport, security) = (take("type"), take("security"));
    let plain = matches!(transport.as_str(), "" | "tcp" | "raw");
    match scheme {
        "vless" => {
            new.id = unescape(login)?;
            new.sni = take("sni");
            match (security.as_str(), transport.as_str()) {
                ("reality", _) if plain => {
                    new.kind = TunnelKind::Reality;
                    new.public_key = take("pbk");
                    new.short_id = take("sid");
                    new.vision = !take("flow").is_empty();
                }
                ("tls", "ws") => {
                    new.kind = TunnelKind::Websocket;
                    new.host_header = take("host");
                    new.pin = take("pin");
                    let path = take("path");
                    if !path.is_empty() {
                        new.path = path;
                    }
                }
                ("" | "none", _) => {
                    return Err("That server uses no encryption, so everyone on the way could read along. Beacon does not use such a server.".into())
                }
                _ => {
                    return Err("Beacon can use VLESS with REALITY, or with a WebSocket and TLS. That link is for another kind.".into())
                }
            }
        }
        "trojan" => {
            if !plain {
                return Err(
                    "Beacon can use Trojan over plain TLS. That link is for another kind.".into(),
                );
            }
            new.kind = TunnelKind::Trojan;
            new.password = unescape(login)?;
            new.sni = take("sni");
            new.pin = take("pin");
        }
        "ssh" => {
            new.kind = TunnelKind::Ssh;
            let (user, password) = login.split_once(':').unwrap_or((login, ""));
            new.user = unescape(user)?;
            new.password = unescape(password)?;
            new.host_key = take("hostkey");
            let key = take("key");
            if !key.is_empty() {
                new.private_key = key_file(&key)?;
            }
            if security == "tls" {
                new.kind = TunnelKind::SshTls;
                new.sni = take("sni");
                new.pin = take("pin");
            }
        }
        _ => return Err(KINDS.into()),
    }
    if new.sni.is_empty() && !new.pin.is_empty() {
        // Any name works, so also the one chosen before.
        new.sni = tunnel.sni.clone();
    }
    // A link seldom has everything. What is there is worth keeping.
    if new.missing().is_some() {
        new.enabled = false;
    }
    Ok(new)
}

// ---- Whether it answers -----------------------------------------------------

/// How the server has been answering.
#[derive(Default)]
pub struct Health {
    pub latency_ms: Option<f32>,
    answered: bool,
    lost_in_a_row: u32,
    /// The settings this is about.
    about: Tunnel,
}

impl Health {
    pub fn note(&mut self, tunnel: &Tunnel, reply: Option<f32>) {
        if self.about != *tunnel {
            *self = Health {
                about: tunnel.clone(),
                ..Health::default()
            };
        }
        self.latency_ms = reply;
        if reply.is_some() {
            self.answered = true;
            self.lost_in_a_row = 0;
        } else {
            self.lost_in_a_row += 1;
        }
    }

    pub fn state(&self, tunnel: &Tunnel) -> TunnelState {
        if !tunnel.enabled {
            TunnelState::Off
        } else if self.about != *tunnel {
            TunnelState::Connecting
        } else if self.lost_in_a_row >= GONE_AFTER {
            TunnelState::Down
        } else if self.answered {
            TunnelState::Up
        } else {
            TunnelState::Connecting
        }
    }

    /// Whether traffic should go out the normal way for now.
    pub fn bypass(&self, tunnel: &Tunnel) -> bool {
        tunnel.fallback == Fallback::Direct && self.state(tunnel) == TunnelState::Down
    }
}

/// Asks for the root's name servers, which every DNS server knows, and
/// times the answer in milliseconds.
async fn ask(port: u16) -> Option<f32> {
    const QUESTION: [u8; 17] = [0xbe, 0xac, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 1];
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.ok()?;
    let asked = Instant::now();
    socket
        .send_to(&QUESTION, (Ipv4Addr::LOCALHOST, port))
        .await
        .ok()?;
    let mut answer = [0; 1500];
    let (size, _) = tokio::time::timeout(ANSWER_WITHIN, socket.recv_from(&mut answer))
        .await
        .ok()?
        .ok()?;
    // Any answer from afar will do, also a refusal. "I could not find out"
    // (2) is sing-box's own, when it did not get through.
    let good = size >= 12 && answer[..2] == QUESTION[..2] && answer[3] & 0x0f != 2;
    good.then(|| asked.elapsed().as_secs_f32() * 1000.0)
}

/// One lookup through the running tunnel.
pub async fn probe() -> Option<f32> {
    ask(DNS_PORT).await
}

/// Tries the server in `config` beside whatever is running. Returns how
/// long a lookup took, or why there was none.
pub async fn test(config: &Config, run: &Path) -> Result<f32, String> {
    let program = find("sing-box").ok_or(
        "sing-box is not installed on this machine, and Beacon needs it to reach the server.",
    )?;
    let file = run.join("tunnel-test.json");
    write(&file, &sing_box(config, TEST_PORT, false), true)?;
    let wrap = wrap_for(&config.tunnel, TEST_PORT).await?;
    let mut child = Command::new(program)
        .args(["--disable-color", "run", "-c"])
        .arg(&file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("cannot start sing-box: {e}"))?;
    let until = Instant::now() + TEST_FOR;
    let mut took = None;
    while took.is_none() && Instant::now() < until && matches!(child.try_wait(), Ok(None)) {
        tokio::time::sleep(Duration::from_millis(300)).await;
        took = ask(TEST_PORT).await;
    }
    if took.is_some() {
        // The first one also paid for connecting.
        took = ask(TEST_PORT).await.or(took);
    }
    let _ = child.start_kill();
    let said = child
        .wait_with_output()
        .await
        .map(|out| String::from_utf8_lossy(&out.stderr).into_owned())
        .unwrap_or_default();
    let _ = std::fs::remove_file(&file);
    took.ok_or_else(|| {
        let line = said
            .lines()
            .rev()
            .find(|line| line.contains("ERROR") || line.contains("FATAL"))
            .unwrap_or_default();
        // sing-box only sees that connection end. `wrap` knows why.
        let tls = wrap.as_ref().map(Wrap::said).unwrap_or_default();
        let line = if tls.is_empty() { line } else { &tls };
        if !line.is_empty() {
            eprintln!("beacond: testing the remote server: {line}");
        }
        explain(&config.tunnel, line)
    })
}

/// What a line from sing-box about a failed test means for the person, and
/// which settings to look at. The line itself can name dozens of sites.
fn explain(tunnel: &Tunnel, line: &str) -> String {
    let title = tunnel.title();
    let has = |text: &str| line.contains(text);
    let reality = tunnel.kind == TunnelKind::Reality;
    // The certificate was for other names: "valid for a, b, not c".
    let names = line
        .split_once("certificate is valid for ")
        .and_then(|(_, rest)| rest.rsplit_once(", not "));
    if let Some((_, asked)) = names {
        let asked = brief(asked);
        return if reality {
            format!("{title} answered but refused the connection, and showed another website instead. It does not seem to be set up for the site name {asked}, and REALITY takes one name only. Use the site name (SNI) from the server's own settings, or one of the other kinds for any name. If the name is right, check the public key and short ID.")
        } else {
            format!("{title} answered, but its certificate is not for {asked}. Check the site name (SNI).")
        };
    }
    if has("unrecognized remote public key") {
        return format!("{title} answered with another key than the one filled in. If you set the server up again, paste its new link. If not, something on the way may be answering in its place.");
    }
    if reality && (has("x509:") || has("reality verification failed")) {
        return format!("{title} answered but refused the connection, and showed a website instead. Check the public key, the short ID and the site name (SNI) against the server's own settings.");
    }
    if has("x509:") {
        return format!("{title} answered, but its certificate is not one Beacon can trust. It may have expired, or be self-signed.");
    }
    if has("connection refused") {
        return format!("Nothing answers on port {} at {}. Check the address and port, that the server's program is running, and the firewall there.", tunnel.port, tunnel.host);
    }
    if has("unable to authenticate") {
        return format!(
            "{title} answered but refused the login. Check the user name and the password or key."
        );
    }
    if has("host key") {
        return format!("{title} answered with another host key than the one filled in. Check the host key, and that this is your server.");
    }
    if has("unexpected HTTP response status") {
        return format!(
            "{title} answered, but not at that path. Check the path and the host header."
        );
    }
    if has("does not look like a TLS handshake") || has("bad HTTP") {
        return format!(
            "Something else answers on port {} at {}. Check the port, and the kind of tunnel.",
            tunnel.port, tunnel.host
        );
    }
    if has("EOF") || has("reset by peer") {
        let what = match tunnel.kind {
            TunnelKind::Reality => "the user ID, and that Vision is set as on the server",
            TunnelKind::Websocket => "the user ID",
            TunnelKind::Trojan => "the password",
            TunnelKind::Ssh | TunnelKind::SshTls => {
                "the port, the user name and the password or key"
            }
        };
        return format!("{title} answered but closed the connection. Check {what}.");
    }
    let timed_out = ["deadline exceeded", "timeout", "timed out", "canceled"];
    if line.is_empty() || timed_out.iter().any(|text| has(text)) {
        return format!("{title} did not answer in time. Check the address and port, and the firewall of the server and of the company you rent it from.");
    }
    // The end says what went wrong; before it are the steps that led there.
    let end = line.rsplit("] ").next().unwrap_or(line);
    format!("{title} did not answer. sing-box says: {}", brief(end))
}

/// `text` on one short line.
fn brief(text: &str) -> String {
    const MOST: usize = 160;
    let text = text.trim();
    if text.chars().count() <= MOST {
        return text.to_owned();
    }
    text.chars().take(MOST).chain(['…']).collect()
}

// ---- Routing ----------------------------------------------------------------

/// Whether both of our rules are in what `ip rule` lists.
fn has_rules(listed: &str) -> bool {
    [NEAR_RULE, FAR_RULE].iter().all(|pref| {
        listed
            .lines()
            .any(|line| line.starts_with(&format!("{pref}:")))
    })
}

/// Sends marked traffic to the tunnel, or, with `on` false, stops that.
/// Safe to repeat: networkd takes rules it does not know away when it
/// restarts, and sing-box's port is a new one after each start of its own.
pub async fn steer(on: bool, new_port: bool) -> Result<(), String> {
    let listed = output("ip", &["-4", "rule"]).await?;
    if !on || !has_rules(&listed) {
        for pref in [NEAR_RULE, FAR_RULE] {
            while output("ip", &["-4", "rule", "del", "pref", pref])
                .await
                .is_ok()
            {}
        }
    }
    if !on {
        // Fails when there is none, which is what is wanted.
        let _ = output("ip", &["-4", "route", "flush", "table", TABLE]).await;
        return Ok(());
    }
    if new_port {
        // Answers come in here from addresses the usual routes say are
        // elsewhere. Loose checking (2) allows that.
        let filter = format!("/proc/sys/net/ipv4/conf/{TUNNEL_IFACE}/rp_filter");
        let _ = std::fs::write(filter, "2");
        let route = [
            "-4",
            "route",
            "replace",
            "default",
            "dev",
            TUNNEL_IFACE,
            "table",
            TABLE,
        ];
        output("ip", &route).await?;
    }
    if !has_rules(&listed) {
        let near = [
            "-4",
            "rule",
            "add",
            "pref",
            NEAR_RULE,
            "fwmark",
            MARK,
            "lookup",
            "main",
            "suppress_prefixlength",
            "0",
        ];
        let far = [
            "-4", "rule", "add", "pref", FAR_RULE, "fwmark", MARK, "lookup", TABLE,
        ];
        output("ip", &near).await?;
        output("ip", &far).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use beacon_proto::net::TunnelUse;

    const ID: &str = "b831381d-6324-4d53-ad4f-8cda48b30811";
    const PUBLIC: &str = "jNXHt1yRo0vDuchQlIP6Z0ZvjT3KtzVI-T4E7RoLJS0";

    fn config(tunnel: Tunnel) -> Config {
        Config {
            tunnel,
            ..Config::default()
        }
    }

    #[test]
    fn a_reality_link_fills_everything_in() {
        let before = Tunnel {
            enabled: true,
            who: TunnelUse::Chosen,
            fallback: Fallback::Direct,
            ..Tunnel::default()
        };
        let link = format!("vless://{ID}@203.0.113.24:8443?type=tcp&security=reality&pbk={PUBLIC}&sid=0123abcd&sni=www.example.com&fp=chrome&flow=xtls-rprx-vision#My%20Dubai");
        let tunnel = read_link(&before, &link).unwrap();
        assert_eq!(tunnel.name, "My Dubai");
        assert_eq!((tunnel.host.as_str(), tunnel.port), ("203.0.113.24", 8443));
        assert_eq!(tunnel.missing(), None);
        assert!(tunnel.enabled && tunnel.vision);
        assert_eq!(tunnel.who, TunnelUse::Chosen);
        assert_eq!(tunnel.fallback, Fallback::Direct);
        let out: Value = serde_json::from_str(&settings(&config(tunnel))).unwrap();
        let server = &out["outbounds"][0];
        assert_eq!(server["type"], "vless");
        assert_eq!(server["flow"], "xtls-rprx-vision");
        assert_eq!(server["tls"]["server_name"], "www.example.com");
        assert_eq!(server["tls"]["reality"]["public_key"], PUBLIC);
        assert_eq!(server["tls"]["reality"]["short_id"], "0123abcd");
    }

    #[test]
    fn websocket_trojan_and_ssh_links() {
        let read = |link: &str| read_link(&Tunnel::default(), link).unwrap();
        let ws = read(&format!("vless://{ID}@vpn.example.org:443?type=ws&security=tls&path=%2Ftunnel&host=cdn.example.org#ws"));
        assert_eq!(
            (ws.kind, ws.path.as_str()),
            (TunnelKind::Websocket, "/tunnel")
        );
        let out = outbound(&ws, DNS_PORT);
        // Without a name of its own, the server's own is shown and checked.
        assert_eq!(out["tls"]["server_name"], "vpn.example.org");
        assert_eq!(out["transport"]["headers"]["Host"], "cdn.example.org");

        let trojan = read("trojan://p%40ss@[2001:db8::7]:443?sni=vpn.example.org");
        assert_eq!(
            (trojan.host.as_str(), trojan.password.as_str()),
            ("2001:db8::7", "p@ss")
        );
        assert_eq!(trojan.missing(), None);

        // The setup script's link carries the server's key, and any name goes.
        let any = read("trojan://p@203.0.113.24:443?type=tcp&security=tls&pin=abc-_&sni=www.example.com#Dubai");
        assert_eq!((any.pin.as_str(), any.missing()), ("abc-_", None));
        let tls = &outbound(&any, DNS_PORT)["tls"];
        assert_eq!((&tls["certificate_public_key_sha256"][0], &tls["insecure"]), (&json!("abc-_"), &Value::Null));
        assert_eq!(outbound(&trojan, DNS_PORT)["tls"]["certificate_public_key_sha256"], Value::Null);
        // Without a name in it, the one chosen before stays.
        assert_eq!(read_link(&any, "trojan://p@203.0.113.24?pin=abc").unwrap().sni, "www.example.com");

        let any = read(&format!("vless://{ID}@203.0.113.24:8444?type=ws&path=%2Fab&security=tls&pin=abc&sni=www.example.com"));
        assert_eq!((any.kind, any.path.as_str()), (TunnelKind::Websocket, "/ab"));
        assert_eq!(outbound(&any, DNS_PORT)["tls"]["certificate_public_key_sha256"][0], "abc");

        // The key that proves which server it is does not come with a link.
        let ssh = read("ssh://beacon:secret@203.0.113.24");
        assert_eq!(
            (ssh.kind, ssh.port, ssh.user.as_str()),
            (TunnelKind::Ssh, 22, "beacon")
        );
        assert_eq!(ssh.missing(), Some("the server's host key"));

        // Unless it is the setup script's.
        let key = "A".repeat(43);
        let link = format!("ssh://beacon-server@vpn.example.org:8446?security=tls&hostkey=ssh-ed25519%20AAAA+/x&key={key}&pin=abc&sni=www.example.com");
        let tls = read(&link);
        assert_eq!((tls.kind, tls.missing()), (TunnelKind::SshTls, None));
        assert_eq!((tls.host_key.as_str(), tls.pin.as_str()), ("ssh-ed25519 AAAA+/x", "abc"));
        assert!(tls.private_key.starts_with("-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIAAA"));
        assert!(read_link(&Tunnel::default(), &link.replace(&key, "AAA")).is_err());
    }

    #[test]
    fn links_that_cannot_work_say_why() {
        let read = |link: &str| read_link(&Tunnel::default(), link).unwrap_err();
        assert!(read("https://example.com").contains("vless://"));
        assert!(read("trojan://example.com").contains("login"));
        assert!(read("hello").contains("vless://"));
        assert!(read("vmess://a@b:1").contains("vless://"));
        assert!(
            read(&format!("vless://{ID}@a.example:80?type=ws&security=none"))
                .contains("no encryption")
        );
        assert!(read(&format!(
            "vless://{ID}@a.example:443?type=grpc&security=tls"
        ))
        .contains("another kind"));
        assert!(read(&format!("vless://{ID}@a.example:4x?security=tls")).contains("port"));
        assert!(read("trojan://a%4@b:1").contains("damaged"));
    }

    /// The lines are sing-box 1.14.11's own.
    #[test]
    fn a_failed_test_says_what_to_check() {
        let say = |kind, line: &str| {
            let tunnel = Tunnel {
                kind,
                name: "Dubai".into(),
                host: "203.0.113.24".into(),
                ..Tunnel::default()
            };
            explain(
                &tunnel,
                &format!("ERROR[0009] [875348206 443ms] dns: exchange failed for . IN NS: {line}"),
            )
        };
        let names: Vec<String> = (0..80).map(|n| format!("site{n}.oracle.com")).collect();
        let other = format!(
            "dial UDP connection: x509: certificate is valid for {}, not www.example.com",
            names.join(", ")
        );
        let text = say(TunnelKind::Reality, &other);
        assert!(
            text.contains("refused")
                && text.contains("www.example.com")
                && text.contains("short ID"),
            "{text}"
        );
        assert!(!text.contains("oracle") && text.len() < 400, "{text}");
        assert!(say(TunnelKind::Trojan, &other).contains("not for www.example.com"));

        let unknown = "dial UDP connection: x509: certificate signed by unknown authority";
        assert!(say(TunnelKind::Reality, unknown).contains("public key"));
        assert!(say(
            TunnelKind::Reality,
            "dial UDP connection: reality verification failed"
        )
        .contains("public key"));
        assert!(say(TunnelKind::Websocket, unknown).contains("trust"));
        assert!(say(TunnelKind::Trojan, "dial UDP connection: unrecognized remote public key: 4q8ziuBP").contains("another key"));
        assert!(say(TunnelKind::Reality, "EOF").contains("user ID"));
        assert!(say(TunnelKind::Trojan, "read destination: EOF").contains("password"));
        assert!(say(
            TunnelKind::Websocket,
            "dial UDP connection: unexpected HTTP response status: 404"
        )
        .contains("path"));
        assert!(say(
            TunnelKind::Reality,
            "dial UDP connection: dial tcp 203.0.113.24:443: connect: connection refused"
        )
        .contains("port 443"));
        assert!(say(TunnelKind::Reality, "context deadline exceeded").contains("in time"));
        let odd = say(TunnelKind::Reality, &"something new ".repeat(50));
        assert!(
            odd.contains("something new") && odd.chars().count() < 220,
            "{odd}"
        );
    }

    #[test]
    fn ssh_looks_names_up_over_tcp() {
        let tunnel = Tunnel {
            kind: TunnelKind::Ssh,
            ..Tunnel::default()
        };
        let out: Value = serde_json::from_str(&settings(&config(tunnel))).unwrap();
        assert_eq!(out["dns"]["servers"][0]["type"], "tcp");
        assert_eq!(out["route"]["rules"][1]["port"], 53);
    }

    /// sing-box talks to `wrap`, and `wrap` to the server through sing-box.
    #[test]
    fn ssh_over_tls_goes_through_the_wrapper() {
        let tunnel = Tunnel {
            kind: TunnelKind::SshTls,
            host: "vpn.example.org".into(),
            port: 8446,
            ..Tunnel::default()
        };
        let out: Value = serde_json::from_str(&settings(&config(tunnel))).unwrap();
        let (ssh, line) = (&out["outbounds"][0], &out["inbounds"][2]);
        assert_eq!((&ssh["type"], &ssh["server"], &ssh["server_port"]), (&json!("ssh"), &json!("127.0.0.1"), &json!(5385)));
        assert_eq!((&line["listen_port"], &line["listen"]), (&json!(5387), &json!("127.0.0.1")));
        assert_eq!((&line["override_address"], &line["override_port"]), (&json!("vpn.example.org"), &json!(8446)));
        assert_eq!(out["route"]["rules"][0], json!({ "inbound": "line", "outbound": "out" }));
        assert_eq!(out["dns"]["servers"][0]["type"], "tcp");
    }

    #[test]
    fn a_dns_server_at_home_is_not_asked_from_afar() {
        let mut config = config(Tunnel {
            enabled: true,
            ..Tunnel::default()
        });
        config.dns.upstream = vec!["192.168.1.5".into()];
        assert!(!carries_dns(&config));
        config.dns.upstream.push("9.9.9.9".into());
        assert_eq!(far_dns(&config), Some("9.9.9.9"));
        assert!(carries_dns(&config));
        config.tunnel.dns = false;
        assert!(!carries_dns(&config));
    }

    #[test]
    fn it_takes_a_few_lost_lookups_to_be_down_and_one_answer_to_be_back() {
        let mut tunnel = Tunnel {
            enabled: true,
            ..Tunnel::default()
        };
        let mut health = Health::default();
        assert_eq!(health.state(&Tunnel::default()), TunnelState::Off);
        assert_eq!(health.state(&tunnel), TunnelState::Connecting);
        health.note(&tunnel, Some(150.0));
        assert_eq!(health.state(&tunnel), TunnelState::Up);
        health.note(&tunnel, None);
        health.note(&tunnel, None);
        assert_eq!(health.state(&tunnel), TunnelState::Up);
        health.note(&tunnel, None);
        assert_eq!(health.state(&tunnel), TunnelState::Down);
        assert!(!health.bypass(&tunnel));
        health.note(&tunnel, Some(150.0));
        assert_eq!(health.state(&tunnel), TunnelState::Up);
        // Other settings: nothing is known about them yet.
        tunnel.fallback = Fallback::Direct;
        assert_eq!(health.state(&tunnel), TunnelState::Connecting);
        for _ in 0..3 {
            health.note(&tunnel, None);
        }
        assert!(health.bypass(&tunnel));
    }

    #[test]
    fn our_rules_are_recognised() {
        let both = "0:\tfrom all lookup local\n3050:\tfrom all fwmark 0xbea lookup main suppress_prefixlength 0\n3051:\tfrom all fwmark 0xbea lookup 3050\n32766:\tfrom all lookup main\n";
        assert!(has_rules(both));
        assert!(!has_rules(
            "0:\tfrom all lookup local\n3051:\tfrom all fwmark 0xbea lookup 3050\n"
        ));
    }
}
