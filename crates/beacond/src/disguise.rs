//! Gets HTTPS past filters that look for the site's name. A browser names
//! the site in the open, in the first thing it says on a connection. The
//! firewall hands us the first packets of each connection (see `render`),
//! after address translation, and what says the name goes out again cut in
//! two inside it, by itself, out of order or behind a decoy. The site puts
//! the pieces together as TCP always does.
//!
//! Everything after that stays in the kernel, and so do limits, counting
//! and blocking. While nobody listens here the kernel lets packets through
//! as they are.

use std::collections::VecDeque;
use std::io::{Error, ErrorKind};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::ops::Range;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::path::Path;
use std::thread::JoinHandle;
use std::time::Duration;

use beacon_proto::net::{Disguise, DisguiseMethod};
use nfq::{Queue, Verdict};
use tokio::net::TcpSocket;
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;

use crate::system::{output, write};

pub const QUEUE: u16 = 3050;
/// For trying a method out, beside the one in use.
const TRY_QUEUE: u16 = 3051;
const TRY_MARK: u32 = 0x0800_0000;
const TRY_TABLE: &str = "beacon_try";
const ANSWER_WITHIN: Duration = Duration::from_secs(4);
/// On what the home sends to the internet, so that the queue takes only that.
pub const HOME_MARK: &str = "0x02000000";
/// On what is sent from here. The firewall leaves it alone.
pub const SENT_MARK: u32 = 0x0400_0000;

/// The most a browser says first, and the most connections waited for.
const HELLO_MAX: usize = 16 * 1024;
const HELD_MAX: usize = 256;

const FIN_SYN_RST: u8 = 0x07;
const PSH: u8 = 0x08;

// ---- Reading ----------------------------------------------------------------

fn be16(bytes: &[u8], at: usize) -> Option<usize> {
    let two = bytes.get(at..at + 2)?;
    Some(usize::from(u16::from_be_bytes([two[0], two[1]])))
}

/// Where things are in a TCP packet.
#[derive(Clone, Copy, Debug)]
struct Layout {
    v6: bool,
    /// Where TCP starts, and where what it carries does.
    tcp: usize,
    data: usize,
}

impl Layout {
    /// `None` for anything but a whole TCP packet in the middle of a connection.
    fn of(packet: &[u8]) -> Option<Layout> {
        let (v6, tcp, length) = match packet.first()? >> 4 {
            4 => {
                let fragment = be16(packet, 6)? & 0x3fff != 0;
                if *packet.get(9)? != 6 || fragment {
                    return None;
                }
                (false, usize::from(packet[0] & 15) * 4, be16(packet, 2)?)
            }
            6 if *packet.get(6)? == 6 => (true, 40, be16(packet, 4)? + 40),
            _ => return None,
        };
        let header = usize::from(packet.get(tcp + 12)? >> 4) * 4;
        let data = tcp + header;
        let whole = tcp >= 20 && header >= 20 && data <= length && length == packet.len();
        (whole && packet[tcp + 13] & FIN_SYN_RST == 0).then_some(Layout { v6, tcp, data })
    }

    fn addresses(self) -> Range<usize> {
        if self.v6 {
            8..40
        } else {
            12..20
        }
    }

    /// Both addresses and ports: which connection it is.
    fn flow(self, packet: &[u8]) -> Vec<u8> {
        [
            &packet[self.addresses()],
            &packet[self.tcp..self.tcp + 4],
        ]
        .concat()
    }

    fn seq(self, packet: &[u8]) -> u32 {
        u32::from_be_bytes(packet[self.tcp + 4..self.tcp + 8].try_into().unwrap())
    }
}

#[derive(Debug, PartialEq)]
enum Name {
    /// Not the start of TLS, or one that names no site.
    None,
    /// Cut off before the name.
    More,
    At(Range<usize>),
}

/// Finds the site's name in the first thing a browser says.
fn find_name(hello: &[u8]) -> Name {
    // A TLS record holding a handshake, and in it a ClientHello.
    for (at, wanted) in [(0, 0x16), (1, 0x03), (5, 0x01)] {
        match hello.get(at) {
            Some(byte) if *byte == wanted => {}
            Some(_) => return Name::None,
            None => return Name::More,
        }
    }
    let end = 5 + be16(hello, 3).unwrap_or(0);
    // Past the end of the record there is nothing to wait for.
    let short = |need: usize| {
        if need > end || need > HELLO_MAX {
            Name::None
        } else {
            Name::More
        }
    };
    let number = |at: usize| be16(hello, at).ok_or(at + 2);
    let walk = || -> Result<Option<Range<usize>>, usize> {
        // After the version and 32 random bytes: the session, the ciphers
        // and the compression methods, each with its length in front.
        let mut at = 43;
        at += 1 + usize::from(*hello.get(at).ok_or(at + 1)?);
        at += 2 + number(at)?;
        at += 1 + usize::from(*hello.get(at).ok_or(at + 1)?);
        let extensions = at + 2 + number(at)?;
        at += 2;
        while at + 4 <= extensions {
            let (kind, length) = (number(at)?, number(at + 2)?);
            if kind == 0 {
                // A list's length, the kind of name, and its length.
                let start = at + 9;
                let name = start..start + number(at + 7)?;
                if name.is_empty() || name.end > at + 4 + length {
                    return Ok(None);
                }
                return if name.end > hello.len() {
                    Err(name.end)
                } else {
                    Ok(Some(name))
                };
            }
            at += 4 + length;
        }
        Ok(None)
    };
    match walk() {
        Ok(Some(name)) => Name::At(name),
        Ok(None) => Name::None,
        Err(need) => short(need),
    }
}

/// Whether the list names this site or one it is part of. An empty list
/// stands for every site.
pub fn listed(sites: &[String], name: &str) -> bool {
    sites.is_empty()
        || sites.iter().any(|site| {
            name.strip_suffix(site.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        })
}

/// Where to cut a name: inside the part a filter would look for, which in
/// `static.example.co.uk` is `example`.
fn cut_in(name: &str) -> usize {
    let labels: Vec<&str> = name.split('.').collect();
    let mut pick = labels.len().saturating_sub(2);
    if pick > 0 && labels[pick].len() <= 3 {
        pick -= 1;
    }
    let before: usize = labels[..pick].iter().map(|label| label.len() + 1).sum();
    before + labels[pick].len().div_ceil(2)
}

// ---- Writing ----------------------------------------------------------------

fn sum(bytes: &[u8]) -> u32 {
    bytes
        .chunks(2)
        .map(|two| u32::from(two[0]) << 8 | two.get(1).copied().map_or(0, u32::from))
        .sum()
}

fn checksum(mut sum: u32) -> [u8; 2] {
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    (!(sum as u16)).to_be_bytes()
}

/// Sets the lengths and checksums of a packet to what is in it.
fn seal(packet: &mut [u8], at: Layout) {
    let length = packet.len();
    if at.v6 {
        packet[4..6].copy_from_slice(&((length - 40) as u16).to_be_bytes());
    } else {
        packet[2..4].copy_from_slice(&(length as u16).to_be_bytes());
        packet[10..12].fill(0);
        let header = checksum(sum(&packet[..at.tcp]));
        packet[10..12].copy_from_slice(&header);
    }
    packet[at.tcp + 16..at.tcp + 18].fill(0);
    let tcp = checksum(
        sum(&packet[at.addresses()]) + 6 + (length - at.tcp) as u32 + sum(&packet[at.tcp..]),
    );
    packet[at.tcp + 16..at.tcp + 18].copy_from_slice(&tcp);
}

/// A packet like `first`, carrying `data[part]` of the same connection.
fn piece(first: &[u8], at: Layout, data: &[u8], part: Range<usize>) -> Vec<u8> {
    let mut packet = first[..at.data].to_vec();
    let seq = at.seq(first).wrapping_add(part.start as u32);
    packet[at.tcp + 4..at.tcp + 8].copy_from_slice(&seq.to_be_bytes());
    if part.end < data.len() {
        packet[at.tcp + 13] &= !PSH;
    }
    packet.extend_from_slice(&data[part]);
    seal(&mut packet, at);
    packet
}

/// What a browser would say first to `name`, as far as a filter reads it.
fn hello_for(name: &str, random: &[u8]) -> Vec<u8> {
    let sized = |bytes: &[u8]| [&(bytes.len() as u16).to_be_bytes()[..], bytes].concat();
    let extension = |kind: u16, body: &[u8]| [&kind.to_be_bytes()[..], &sized(body)].concat();
    let entry = [&[0][..], &sized(name.as_bytes())].concat();
    let mut extensions = [
        extension(0, &sized(&entry)),
        extension(10, &sized(&[0, 0x1d, 0, 0x17, 0, 0x18])),
        extension(11, &[1, 0]),
        extension(13, &sized(&[4, 3, 8, 4, 4, 1, 5, 3, 8, 5, 5, 1])),
        extension(16, &sized(b"\x02h2\x08http/1.1")),
        extension(43, &[4, 3, 4, 3, 3]),
        extension(51, &sized(&[&[0, 0x1d][..], &sized(random)].concat())),
    ]
    .concat();
    // Padded to the size browsers pad to.
    let room = 381usize.saturating_sub(extensions.len());
    extensions.extend(extension(21, &vec![0; room]));
    let ciphers = [0x13, 1, 0x13, 2, 0x13, 3, 0xc0, 0x2b, 0xc0, 0x2f, 0xc0, 0x2c, 0xc0, 0x30];
    let body = [
        &[3, 3][..],
        random,
        &[32],
        random,
        &sized(&ciphers),
        &[1, 0],
        &sized(&extensions),
    ]
    .concat();
    let handshake = [&[1, 0][..], &sized(&body)].concat();
    [&[0x16, 3, 1][..], &sized(&handshake)].concat()
}

/// A harmless packet for the filter alone. It dies on the way, and a server
/// it reaches all the same throws it away: it claims a signature (RFC 2385)
/// that the connection never agreed on.
fn decoy(first: &[u8], at: Layout, settings: &Disguise, random: &[u8]) -> Vec<u8> {
    let mut packet = first[..at.tcp + 20].to_vec();
    packet.extend([19, 18]);
    packet.extend(&random[..16]);
    packet.extend([1, 1]);
    packet[at.tcp + 12] = 10 << 4;
    packet[if at.v6 { 7 } else { 8 }] = settings.ttl;
    packet.extend(hello_for(&settings.decoy, random));
    seal(&mut packet, at);
    packet
}

// ---- Deciding ---------------------------------------------------------------

/// The start of a connection whose name has not come yet. Browsers now say
/// so much first that it can take two packets.
struct Held<T> {
    flow: Vec<u8>,
    packets: Vec<(T, Vec<u8>)>,
    said: Vec<u8>,
}

#[derive(Debug, PartialEq)]
enum Do<T> {
    /// Let these through as they are.
    Pass(Vec<T>),
    /// Nothing yet.
    Hold,
    /// Send these packets in place of the ones that came.
    Replace(Vec<T>, Vec<Vec<u8>>),
}

struct Desk<T> {
    held: VecDeque<Held<T>>,
}

impl<T> Desk<T> {
    /// `id` is what the kernel knows the packet by.
    fn take(&mut self, settings: &Disguise, id: T, packet: &[u8]) -> Do<T> {
        let Some(at) = Layout::of(packet).filter(|at| at.data < packet.len()) else {
            return Do::Pass(vec![id]);
        };
        let flow = at.flow(packet);
        let earlier = self.held.iter().position(|held| held.flow == flow);
        let mut held = match earlier.and_then(|i| self.held.remove(i)) {
            Some(held) => held,
            None => Held {
                flow,
                packets: Vec::new(),
                said: Vec::new(),
            },
        };
        let next = held
            .packets
            .first()
            .is_none_or(|(_, first)| {
                Layout::of(first).is_some_and(|start| {
                    start.seq(first).wrapping_add(held.said.len() as u32) == at.seq(packet)
                })
            });
        held.packets.push((id, packet.to_vec()));
        // Sent again, or out of order: something was lost. Better a
        // connection the filter may see than none.
        if !next {
            return Do::Pass(held.ids());
        }
        held.said.extend_from_slice(&packet[at.data..]);
        match find_name(&held.said) {
            Name::None => Do::Pass(held.ids()),
            Name::More => {
                self.held.push_back(held);
                if self.held.len() > HELD_MAX {
                    let oldest = self.held.pop_front();
                    return Do::Pass(oldest.map(Held::ids).unwrap_or_default());
                }
                Do::Hold
            }
            Name::At(name) => {
                let site = String::from_utf8_lossy(&held.said[name.clone()]).to_ascii_lowercase();
                if !listed(&settings.sites, &site) {
                    return Do::Pass(held.ids());
                }
                let packets = held.disguised(settings, name.start + cut_in(&site));
                Do::Replace(held.ids(), packets)
            }
        }
    }
}

impl<T> Held<T> {
    fn ids(self) -> Vec<T> {
        self.packets.into_iter().map(|(id, _)| id).collect()
    }

    /// What to send instead, cut at `cut`, after the first byte, and where
    /// the packets that came were.
    fn disguised(&self, settings: &Disguise, cut: usize) -> Vec<Vec<u8>> {
        let first = &self.packets[0].1;
        let Some(at) = Layout::of(first) else {
            return Vec::new();
        };
        let mut cuts = vec![0, 1, cut];
        let mut end = 0;
        for (_, packet) in &self.packets {
            end += packet.len() - Layout::of(packet).map_or(packet.len(), |at| at.data);
            cuts.push(end);
        }
        cuts.sort_unstable();
        cuts.dedup();
        let mut out: Vec<Vec<u8>> = cuts
            .windows(2)
            .map(|two| piece(first, at, &self.said, two[0]..two[1]))
            .collect();
        if settings.method != DisguiseMethod::Split {
            out.reverse();
        }
        if settings.method == DisguiseMethod::Decoy {
            // The browser's own random bytes: they mean nothing here.
            out.insert(0, decoy(first, at, settings, &self.said[11..43]));
        }
        out
    }
}

// ---- Running ----------------------------------------------------------------

/// Sends whole packets, addresses and all.
struct Sender {
    v4: OwnedFd,
    /// Missing where the kernel has no IPv6.
    v6: Option<OwnedFd>,
}

impl Sender {
    fn open() -> Result<Sender, Error> {
        let socket = |family| {
            // SAFETY: plain system calls; the number is checked, then owned.
            let fd = unsafe {
                let kind = libc::SOCK_RAW | libc::SOCK_CLOEXEC;
                let fd = libc::socket(family, kind, libc::IPPROTO_RAW);
                if fd < 0 {
                    return Err(Error::last_os_error());
                }
                OwnedFd::from_raw_fd(fd)
            };
            let mark = SENT_MARK;
            // SAFETY: the pointer and the length are those of `mark`.
            let set = unsafe {
                libc::setsockopt(
                    fd.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_MARK,
                    (&raw const mark).cast(),
                    size_of::<u32>() as libc::socklen_t,
                )
            };
            if set < 0 {
                return Err(Error::last_os_error());
            }
            Ok(fd)
        };
        Ok(Sender {
            v4: socket(libc::AF_INET)?,
            v6: socket(libc::AF_INET6).ok(),
        })
    }

    fn send(&self, packet: &[u8]) -> Result<(), Error> {
        let sent = if packet[0] >> 4 == 4 {
            let to: [u8; 4] = packet[16..20].try_into().unwrap();
            // SAFETY: all zeroes is a valid sockaddr_in.
            let mut address: libc::sockaddr_in = unsafe { std::mem::zeroed() };
            address.sin_family = libc::AF_INET as libc::sa_family_t;
            address.sin_addr.s_addr = u32::from(Ipv4Addr::from(to)).to_be();
            send_to(&self.v4, packet, &address)
        } else {
            let to: [u8; 16] = packet[24..40].try_into().unwrap();
            // SAFETY: all zeroes is a valid sockaddr_in6.
            let mut address: libc::sockaddr_in6 = unsafe { std::mem::zeroed() };
            address.sin6_family = libc::AF_INET6 as libc::sa_family_t;
            address.sin6_addr.s6_addr = Ipv6Addr::from(to).octets();
            let v6 = self.v6.as_ref().ok_or(ErrorKind::Unsupported)?;
            send_to(v6, packet, &address)
        };
        if sent < 0 {
            return Err(Error::last_os_error());
        }
        Ok(())
    }
}

/// `address` must be the kind of address that belongs to the socket.
fn send_to<A>(socket: &OwnedFd, packet: &[u8], address: &A) -> isize {
    // SAFETY: both pointers go with the sizes of what they point to.
    unsafe {
        libc::sendto(
            socket.as_raw_fd(),
            packet.as_ptr().cast(),
            packet.len(),
            0,
            (&raw const *address).cast(),
            size_of::<A>() as libc::socklen_t,
        )
    }
}

/// The running disguise. It stops when this is dropped.
pub struct Running {
    settings: Arc<Mutex<Disguise>>,
    done: Arc<AtomicU64>,
    /// Closing it wakes the thread, which then ends.
    stop: Option<UnixStream>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop = None;
        if let Some(thread) = self.thread.take() {
            // It is never busy for long. The queue is free once it is gone.
            let _ = thread.join();
        }
    }
}

impl Running {
    pub fn start(settings: &Disguise) -> Result<Running, String> {
        Running::on(QUEUE, settings)
    }

    fn on(number: u16, settings: &Disguise) -> Result<Running, String> {
        let failed = |e: Error| format!("Filter bypass cannot start: {e}");
        let mut queue = Queue::open().map_err(failed)?;
        queue.bind(number).map_err(failed)?;
        // When packets come faster than they are looked at, let them pass.
        queue.set_fail_open(number, true).map_err(failed)?;
        queue.set_nonblocking(true);
        let sender = Sender::open().map_err(failed)?;
        let (stop, stopped) = UnixStream::pair().map_err(failed)?;
        let settings = Arc::new(Mutex::new(settings.clone()));
        let done = Arc::new(AtomicU64::new(0));
        let (now, count) = (settings.clone(), done.clone());
        let thread = std::thread::Builder::new()
            .name("disguise".into())
            .spawn(move || {
                if let Err(e) = serve(&mut queue, &sender, &stopped, &now, &count) {
                    beacon_kit::log!("filter bypass stopped: {e}");
                }
            })
            .map_err(failed)?;
        Ok(Running {
            settings,
            done,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    pub fn alive(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Takes effect from the next connection on.
    pub fn set(&self, settings: &Disguise) {
        self.settings.lock().unwrap().clone_from(settings);
    }

    /// How many connections were disguised since it was started.
    pub fn done(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
    }
}

fn serve(
    queue: &mut Queue,
    sender: &Sender,
    stopped: &UnixStream,
    settings: &Mutex<Disguise>,
    done: &AtomicU64,
) -> Result<(), Error> {
    let mut desk = Desk {
        held: VecDeque::new(),
    };
    loop {
        let wait = |fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let mut fds = [wait(queue.as_raw_fd()), wait(stopped.as_raw_fd())];
        // SAFETY: the pointer and the count are those of `fds`.
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
            let e = Error::last_os_error();
            if e.kind() == ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if fds[1].revents != 0 {
            break;
        }
        loop {
            let message = match queue.recv() {
                Ok(message) => message,
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                // Some were missed, and the kernel let those through.
                Err(e) if e.raw_os_error() == Some(libc::ENOBUFS) => continue,
                Err(e) => return Err(e),
            };
            let packet = message.get_payload().to_vec();
            let what = desk.take(&settings.lock().unwrap(), message, &packet);
            let (messages, verdict) = match what {
                Do::Hold => continue,
                Do::Pass(messages) => (messages, Verdict::Accept),
                Do::Replace(messages, packets) => {
                    // The first failing means none went out: then the
                    // originals do. Later, TCP itself sends what is missing.
                    let sent = packets.iter().map(|p| sender.send(p)).take_while(Result::is_ok);
                    if sent.count() > 0 {
                        done.fetch_add(1, Ordering::Relaxed);
                        (messages, Verdict::Drop)
                    } else {
                        (messages, Verdict::Accept)
                    }
                }
            };
            for mut message in messages {
                message.set_verdict(verdict);
                queue.verdict(message)?;
            }
        }
    }
    // Closing the queue would drop what is still held.
    for mut message in desk.held.into_iter().flat_map(Held::ids) {
        message.set_verdict(Verdict::Accept);
        queue.verdict(message)?;
    }
    Ok(())
}

// ---- Trying -----------------------------------------------------------------

/// Tells whether a site can be reached: the real one, by its certificate.
/// A provider's page saying "blocked" has none for it.
fn connector() -> Result<TlsConnector, String> {
    let mut roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    // Where OpenSSL looks too, for one's own authority.
    if let Some(file) = std::env::var_os("SSL_CERT_FILE") {
        let own = CertificateDer::pem_file_iter(file).into_iter().flatten();
        roots.add_parsable_certificates(own.flatten());
    }
    let config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS cannot be used: {e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

/// Whether the site answers, with its first packets marked for the queue
/// or without.
async fn reaches(tls: &TlsConnector, site: &str, to: Ipv4Addr, marked: bool) -> bool {
    let shake = async {
        let socket = TcpSocket::new_v4().ok()?;
        if marked {
            let mark = TRY_MARK;
            // SAFETY: the pointer and the length are those of `mark`.
            let set = unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_MARK,
                    (&raw const mark).cast(),
                    size_of::<u32>() as libc::socklen_t,
                )
            };
            if set < 0 {
                return None;
            }
        }
        let line = socket.connect((to, 443).into()).await.ok()?;
        let name = ServerName::try_from(site.to_owned()).ok()?;
        tls.connect(name, line).await.ok()
    };
    let shaken = tokio::time::timeout(ANSWER_WITHIN, shake).await;
    matches!(shaken, Ok(Some(_)))
}

/// What to try, mildest first. How far a decoy has to go differs from line
/// to line, so it is sent to several distances.
fn tries(now: &Disguise) -> Vec<Disguise> {
    let with = |method, ttl| Disguise {
        method,
        ttl,
        sites: Vec::new(),
        ..now.clone()
    };
    let mut distances = vec![now.ttl];
    distances.extend([4, 8, 12, 20].iter().filter(|ttl| **ttl != now.ttl));
    [DisguiseMethod::Split, DisguiseMethod::Reorder]
        .into_iter()
        .map(|method| with(method, now.ttl))
        .chain(distances.iter().map(|ttl| with(DisguiseMethod::Decoy, *ttl)))
        .collect()
}

/// The mildest settings that get to `site`, or `None` when it needs none.
/// Only connections made here are touched, beside whatever is in use.
pub async fn find(site: &str, now: &Disguise, run: &Path) -> Result<Option<Disguise>, String> {
    let to = tokio::net::lookup_host((site, 443))
        .await
        .map_err(|_| format!("The name {site} was not found. It may be blocked by DNS."))?
        .find_map(|address| match address.ip() {
            std::net::IpAddr::V4(ip) => Some(ip),
            std::net::IpAddr::V6(_) => None,
        })
        .ok_or_else(|| format!("{site} has no IPv4 address."))?;
    let tls = connector()?;
    // Twice, so that one lost packet does not count as a filter.
    for _ in 0..2 {
        if reaches(&tls, site, to, false).await {
            return Ok(None);
        }
    }
    let rules = format!(
        "table inet {TRY_TABLE}\ndelete table inet {TRY_TABLE}\ntable inet {TRY_TABLE} {{\n\tchain out {{\n\t\ttype filter hook postrouting priority 110; policy accept;\n\t\tmeta mark {TRY_MARK:#x} tcp dport 443 queue num {TRY_QUEUE} bypass\n\t}}\n\tchain sent {{\n\t\ttype filter hook output priority raw; policy accept;\n\t\tmeta mark {SENT_MARK:#x} notrack\n\t}}\n}}\n"
    );
    let file = run.join("try.nft");
    write(&file, &rules, false)?;
    output("nft", &["-f", &file.to_string_lossy()]).await?;
    let found = try_all(site, to, now, &tls).await;
    let _ = output("nft", &["delete", "table", "inet", TRY_TABLE]).await;
    found?.map(Some).ok_or_else(|| {
        format!("Nothing here gets to {site}. It is probably blocked by its address or by DNS, or it is down. The remote server gets past the first two.")
    })
}

async fn try_all(
    site: &str,
    to: Ipv4Addr,
    now: &Disguise,
    tls: &TlsConnector,
) -> Result<Option<Disguise>, String> {
    let running = Running::on(TRY_QUEUE, now)?;
    for settings in tries(now) {
        running.set(&settings);
        let before = running.done();
        // Counted, or it was not this that got through.
        if reaches(tls, site, to, true).await && running.done() > before {
            return Ok(Some(settings));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RANDOM: [u8; 32] = [7; 32];

    fn packet(v6: bool, seq: u32, data: &[u8]) -> Vec<u8> {
        let mut packet = if v6 {
            let mut ip = vec![0; 40];
            (ip[0], ip[6], ip[7]) = (0x60, 6, 64);
            (ip[23], ip[39]) = (1, 2);
            ip
        } else {
            let mut ip = vec![0; 20];
            (ip[0], ip[8], ip[9]) = (0x45, 64, 6);
            ip[12..20].copy_from_slice(&[192, 0, 2, 1, 192, 0, 2, 2]);
            ip
        };
        let tcp = packet.len();
        packet.extend([0x9c, 0x40, 1, 187]);
        packet.extend(seq.to_be_bytes());
        packet.extend([0, 0, 0, 1, 5 << 4, 0x18, 1, 0, 0, 0, 0, 0]);
        packet.extend(data);
        let data = tcp + 20;
        seal(&mut packet, Layout { v6, tcp, data });
        packet
    }

    fn settings(method: DisguiseMethod) -> Disguise {
        Disguise {
            enabled: true,
            method,
            ..Disguise::default()
        }
    }

    fn desk() -> Desk<u32> {
        Desk {
            held: VecDeque::new(),
        }
    }

    /// What the server ends up with, and that every packet is sound.
    fn joined(packets: &[Vec<u8>], start: u32) -> Vec<u8> {
        let mut parts: Vec<(u32, &[u8])> = Vec::new();
        for packet in packets {
            let at = Layout::of(packet).expect("a whole packet");
            let mut again = packet.clone();
            seal(&mut again, at);
            assert_eq!(*packet, again);
            parts.push((at.seq(packet).wrapping_sub(start), &packet[at.data..]));
        }
        parts.sort();
        let mut out = Vec::new();
        for (offset, data) in parts {
            assert_eq!(offset as usize, out.len());
            out.extend(data);
        }
        out
    }

    #[test]
    fn finds_the_name() {
        let hello = hello_for("www.example.com", &RANDOM);
        let Name::At(name) = find_name(&hello) else {
            panic!("no name");
        };
        assert_eq!(&hello[name.clone()], b"www.example.com");
        for end in 0..name.end {
            assert_eq!(find_name(&hello[..end]), Name::More, "{end}");
        }
        assert_eq!(find_name(b"GET / HTTP/1.1\r\n"), Name::None);
        // An answer later in the handshake, and lengths that lie.
        assert_eq!(find_name(&[0x16, 3, 3, 0, 70, 16, 0, 0]), Name::None);
        let mut short = hello.clone();
        short[4] = 60;
        short[3] = 0;
        assert_eq!(find_name(&short[..name.start]), Name::None);
        // Whatever is changed in it, reading it does not fail.
        for at in 0..hello.len() {
            let mut bad = hello.clone();
            bad[at] = 0xff;
            let _ = find_name(&bad);
        }
    }

    #[test]
    fn cuts_the_part_a_filter_looks_for() {
        for (name, left) in [
            ("example.com", "exam"),
            ("www.example.com", "www.exam"),
            ("static.xx.example.net", "static.xx.exam"),
            ("news.example.co.uk", "news.exam"),
            ("x.com", "x"),
            ("t.co", "t"),
            ("localhost", "local"),
        ] {
            assert_eq!(&name[..cut_in(name)], left);
        }
    }

    #[test]
    fn tries_the_mildest_first() {
        let now = Disguise { sites: vec!["a.org".into()], ..Disguise::default() };
        let tries: Vec<_> = tries(&now).into_iter().map(|t| {
            assert!(t.sites.is_empty());
            (t.method, t.ttl)
        }).collect();
        use DisguiseMethod::*;
        assert_eq!(tries, [(Split, 8), (Reorder, 8), (Decoy, 8), (Decoy, 4), (Decoy, 12), (Decoy, 20)]);
        assert!(connector().is_ok());
    }

    #[test]
    fn picks_the_sites_on_the_list() {
        let sites = ["example.com".to_owned()];
        assert!(listed(&[], "a.org"));
        assert!(listed(&sites, "example.com") && listed(&sites, "www.example.com"));
        assert!(!listed(&sites, "notexample.com") && !listed(&sites, "example.com.org"));
    }

    #[test]
    fn no_packet_holds_the_name_and_the_server_gets_it_all() {
        let hello = hello_for("www.example.com", &RANDOM);
        for v6 in [false, true] {
            // Near the end, so that the numbers start again inside it.
            let start = u32::MAX - 50;
            let whole = packet(v6, start, &hello);
            for method in [DisguiseMethod::Split, DisguiseMethod::Reorder] {
                let Do::Replace(ids, packets) = desk().take(&settings(method), 1, &whole) else {
                    panic!("not replaced");
                };
                assert_eq!((ids, packets.len()), (vec![1], 3));
                let has = |p: &Vec<u8>| p.windows(7).any(|w| w == b"example");
                assert!(!packets.iter().any(has));
                assert_eq!(joined(&packets, start), hello);
                let first = Layout::of(&packets[0]).unwrap().seq(&packets[0]);
                assert_eq!(first == start, method == DisguiseMethod::Split);
            }
        }
    }

    #[test]
    fn the_decoy_goes_first_and_no_server_takes_it() {
        let hello = hello_for("www.example.com", &RANDOM);
        let settings = settings(DisguiseMethod::Decoy);
        let whole = packet(false, 9, &hello);
        let Do::Replace(_, packets) = desk().take(&settings, 1, &whole) else {
            panic!("not replaced");
        };
        let fake = &packets[0];
        let at = Layout::of(fake).unwrap();
        assert_eq!((at.seq(fake), fake[8]), (9, settings.ttl));
        assert_eq!(fake[at.tcp + 20..at.tcp + 22], [19, 18]);
        let Name::At(name) = find_name(&fake[at.data..]) else {
            panic!("no name");
        };
        assert_eq!(fake[at.data..][name], *settings.decoy.as_bytes());
        assert_eq!(joined(&packets[1..], 9), hello);
    }

    #[test]
    fn waits_for_a_name_in_the_second_packet() {
        let hello = hello_for("www.example.com", &RANDOM);
        let (a, b) = hello.split_at(100);
        let (a, b) = (packet(false, 5, a), packet(false, 105, b));
        let on = settings(DisguiseMethod::Split);
        let mut desk = desk();
        assert_eq!(desk.take(&on, 1, &a), Do::Hold);
        let Do::Replace(ids, packets) = desk.take(&on, 2, &b) else {
            panic!("not replaced");
        };
        assert_eq!(ids, [1, 2]);
        assert_eq!(joined(&packets, 5), hello);
        assert!(desk.held.is_empty());
        // The first one again, because the second was lost: both go.
        assert_eq!(desk.take(&on, 1, &a), Do::Hold);
        assert_eq!(desk.take(&on, 3, &a), Do::Pass(vec![1, 3]));
        assert!(desk.held.is_empty());
    }

    #[test]
    fn leaves_the_rest_alone() {
        let hello = hello_for("www.example.com", &RANDOM);
        let mut on = settings(DisguiseMethod::Decoy);
        on.sites = vec!["other.org".into()];
        let mut desk = desk();
        assert_eq!(desk.take(&on, 1, &packet(false, 1, &hello)), Do::Pass(vec![1]));
        assert_eq!(desk.take(&on, 2, &packet(false, 1, b"")), Do::Pass(vec![2]));
        assert_eq!(desk.take(&on, 3, &packet(false, 1, b"\x17\x03\x03")), Do::Pass(vec![3]));
        assert_eq!(desk.take(&on, 4, b"\x45"), Do::Pass(vec![4]));
        assert_eq!(desk.take(&on, 5, b""), Do::Pass(vec![5]));
        // Never more than so many waiting.
        for port in 0..HELD_MAX as u32 + 1 {
            let mut start = packet(false, 1, &hello[..50]);
            start[20..22].copy_from_slice(&(port as u16).to_be_bytes());
            let what = desk.take(&on, port, &start);
            let full = port == HELD_MAX as u32;
            assert_eq!(what, if full { Do::Pass(vec![0]) } else { Do::Hold });
        }
    }
}
