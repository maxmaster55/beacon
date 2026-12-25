#!/usr/bin/env python3
"""Loads Beacon's generated firewall and DNS settings into a real kernel and
real dnsmasq, and sends traffic through them.

It builds a tiny network out of namespaces: a "provider" on one side of the
router, a PC and a camera on the home side. Nothing outside the namespaces
is touched, and no root is needed: the script re-runs itself with
`unshare -rn`, where it is root over a network of its own.

Needs `nft`, `dnsmasq`, `ip`, `unshare` and `nsenter`. Set NFT or DNSMASQ to
use a program that is not on PATH.
"""
import json, os, shutil, socket, struct, subprocess, sys, tempfile, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import checklib  # noqa: E402

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TARGET = os.environ.get("CARGO_TARGET_DIR", os.path.join(ROOT, "target"))
BEACOND = os.path.join(TARGET, "debug", "beacond")
NFT = os.environ.get("NFT") or shutil.which("nft")
DNSMASQ = os.environ.get("DNSMASQ") or shutil.which("dnsmasq")

CAMERA_MAC = "02:00:00:00:00:80"
PC_MAC = "02:00:00:00:00:10"
LAPTOP_MAC = "02:00:00:00:00:30"
NAS_MAC = "02:00:00:00:00:40"
GUEST_MAC = "02:00:00:00:00:70"
KEY = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="

SETTINGS = {
    "wan": {"iface": "enp1s0"},
    "lan": {"ifaces": ["enp2s0"]},
    "dns": {"upstream": ["203.0.113.1"], "deny": ["ads.example"],
            "records": [{"name": "nas.lan", "ip": "192.168.1.10"}]},
    "firewall": {
        "forwards": [{"id": 1, "name": "Jellyfin", "proto": "tcp", "port": 8096,
                      "to": "192.168.1.10", "to_port": 9000, "enabled": True}],
        "rules": [{"id": 2, "name": "No telnet out", "action": "reject", "from": "home",
                   "to": "internet", "proto": "tcp", "port": 23, "enabled": True}],
    },
    "vpn": {"enabled": True, "private_key": KEY, "public_key": KEY,
            "peers": [{"id": 3, "name": "Phone", "public_key": KEY, "address": "10.8.0.2", "enabled": True}]},
    "wifi": {"enabled": True, "iface": "wlan0", "password": "correct horse", "country": "DE",
             "guest": {"enabled": True, "password": "guests only"}},
    # Each device without its own limit: 4 Mb/s, 500 kB/s. The data
    # budget's slowing: 2 Mb/s, 250 kB/s.
    "qos": {"default_limit_mbit": 4},
    "budget": {"slow_mbit": 2},
    "devices": [
        {"mac": CAMERA_MAC, "blocked": True, "bed_from": "23:00", "bed_to": "07:00"},
        # 8 Mb/s down (1000 kB/s), 2 up (250 kB/s).
        {"mac": PC_MAC, "fixed_ip": "192.168.1.10", "limit_mbit": 8, "limit_up_mbit": 2,
         "bed_from": "23:00", "bed_to": "07:00"},
        {"mac": NAS_MAC, "unlimited": True, "bed_from": "23:00", "bed_to": "07:00"},
    ],
}

results = []


def check(name, ok, detail=""):
    results.append(ok)
    print(("ok   " if ok else "FAIL ") + name + (f"  [{detail}]" if detail and not ok else ""))


def sh(*args, check_=True):
    done = subprocess.run(args, capture_output=True, text=True)
    if check_ and done.returncode != 0:
        sys.exit(f"{' '.join(args)}: {done.stderr.strip()}")
    return done


class Ns:
    """A network namespace kept alive by a sleeping process."""

    def __init__(self):
        self.proc = subprocess.Popen(["unshare", "-n", "sleep", "600"])
        time.sleep(0.2)
        self.pid = str(self.proc.pid)

    def run(self, *args, **kw):
        return subprocess.run(["nsenter", f"--net=/proc/{self.pid}/ns/net", *args],
                              capture_output=True, text=True, **kw)

    def spawn(self, *args):
        return subprocess.Popen(["nsenter", f"--net=/proc/{self.pid}/ns/net", *args],
                                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)

    def py(self, code, timeout=6):
        try:
            return self.run(sys.executable, "-c", code, timeout=timeout)
        except subprocess.TimeoutExpired:
            return subprocess.CompletedProcess([], 124, "", "timeout")


SERVER = """
import socket,sys
s=socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("0.0.0.0", int(sys.argv[1]))); s.listen(8)
print("ready", flush=True)
while True:
    c,a=s.accept(); c.sendall(a[0].encode()); c.close()
"""
CONNECT = """
import socket
s=socket.create_connection(("{host}", {port}), timeout=2)
print(s.recv(100).decode())
"""


# Sends ("g") or takes ("p") data as fast as it can, so speeds can be
# measured where the data arrives.
FLOW = """
import socket,sys,threading,time
s=socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("0.0.0.0", int(sys.argv[1]))); s.listen(16)
print("ready", flush=True)
def serve(c):
    try:
        if c.recv(1) == b"g":
            block = b"x" * 65536
            while True: c.sendall(block)
        n, start = 0, time.time()
        while True:
            got = c.recv(65536)
            if not got: break
            n += len(got)
        c.sendall(str(n / (time.time() - start) / 1000).encode())
    except OSError: pass
    finally: c.close()
while True:
    c, _ = s.accept(); threading.Thread(target=serve, args=(c,), daemon=True).start()
"""
MEASURE = """
import socket,time
s=socket.create_connection(("{host}", {port}), timeout=3, source_address=("{src}", 0))
s.settimeout(1); start=time.time(); n=0
if "{way}" == "down":
    s.sendall(b"g")
    while time.time()-start < {secs}:
        try: n += len(s.recv(65536))
        except socket.timeout: pass
    print(n / {secs} / 1000)
else:
    s.sendall(b"p"); block = b"x" * 16384
    while time.time()-start < {secs}:
        try: s.send(block)
        except socket.timeout: pass
    s.shutdown(socket.SHUT_WR); s.settimeout(60)
    print(s.recv(100).decode())
"""


class Router:
    """The router's own network, where this script runs, for `speed`."""

    def py(self, code, timeout=6):
        return subprocess.run([sys.executable, "-c", code], capture_output=True, text=True, timeout=timeout)


def speed(ns, way, host, port, secs=4, src=""):
    """kB/s from `ns` (from address `src`, if given) to or from a FLOW
    server, measured where the data arrives; 0 if it fails."""
    done = ns.py(MEASURE.format(way=way, host=host, port=port, secs=secs, src=src), timeout=secs + 70)
    try:
        return float(done.stdout.strip())
    except ValueError:
        return 0.0


def near(measured, kbytes):
    """Policing lets bursts through and TCP backs off below the rate: within 0.4x to 1.6x."""
    return 0.4 * kbytes <= measured <= 1.6 * kbytes


def hold(work, paused=(), slowed=()):
    """Fills the sets the way beacond does: the main table, then the meter."""
    def fill(family, table, name, macs):
        text = f"flush set {family} {table} {name}\n"
        return text + (f"add element {family} {table} {name} {{ {', '.join(macs)} }}\n" if macs else "")
    for name, text in [("enforced.nft", fill("inet", "beacon", "paused", paused) + fill("inet", "beacon", "slowed", slowed)),
                       ("enforced-meter.nft", fill("bridge", "beacon_meter", "slowed", slowed))]:
        path = os.path.join(work, name)
        open(path, "w").write(text)
        # As in beacond: one that fails, for a table not loaded yet, is harmless.
        sh(NFT, "-f", path, check_=False)


def connect(ns, host, port):
    """What the server says the caller's address was, or None."""
    done = ns.py(CONNECT.format(host=host, port=port))
    return done.stdout.strip() if done.returncode == 0 else None


def query(name):
    """A DNS question for `name`'s address."""
    packet = struct.pack(">HHHHHH", 0x1234, 0x0100, 1, 0, 0, 0)
    packet += b"".join(bytes([len(p)]) + p.encode() for p in name.split(".")) + b"\0"
    return packet + struct.pack(">HH", 1, 1)


DNS_QUERY = query("router.lan")


def dns(server, name):
    """Asks `server` for `name`'s address. Returns it, or a reply-code word."""
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.settimeout(3)
    s.sendto(query(name), (server, 53))
    try:
        reply = s.recv(512)
    except socket.timeout:
        return "timeout"
    code = reply[3] & 0x0F
    answers = struct.unpack(">H", reply[6:8])[0]
    if code:
        return f"code {code}"
    if not answers:
        return "empty"
    return socket.inet_ntoa(reply[-4:])


def main():
    work = tempfile.mkdtemp(prefix="beacon-rules-")
    settings = os.path.join(work, "settings.json")
    json.dump(SETTINGS, open(settings, "w"))
    out, data = os.path.join(work, "out"), os.path.join(work, "data")
    done = sh(BEACOND, "--data", data, "--render", out, "--config", settings)
    run = os.path.join(data, "run")
    open(os.path.join(run, "blocklist.conf"), "w").close()

    # The network: provider -- enp1s0 [router] br-lan -- pc, camera.
    provider, pc, camera, laptop, nas, guest = Ns(), Ns(), Ns(), Ns(), Ns(), Ns()
    docker = Ns()  # a container on Docker's own bridge
    sh("ip", "link", "add", "enp1s0", "type", "veth", "peer", "name", "w0")
    sh("ip", "link", "set", "w0", "netns", provider.pid)
    sh("ip", "addr", "add", "203.0.113.7/24", "dev", "enp1s0")
    sh("ip", "link", "add", "br-lan", "type", "bridge")
    sh("ip", "addr", "add", "192.168.1.1/24", "dev", "br-lan")
    sh("ip", "link", "add", "br-guest", "type", "bridge")
    sh("ip", "addr", "add", "192.168.9.1/24", "dev", "br-guest")
    sh("ip", "link", "add", "wg0", "type", "bridge")
    sh("ip", "addr", "add", "10.8.0.1/24", "dev", "wg0")
    for name, ns, ip, mac in [("p", pc, "192.168.1.10", PC_MAC), ("c", camera, "192.168.1.80", CAMERA_MAC),
                              ("l", laptop, "192.168.1.30", LAPTOP_MAC), ("n", nas, "192.168.1.40", NAS_MAC)]:
        sh("ip", "link", "add", f"{name}0", "type", "veth", "peer", "name", f"{name}1")
        sh("ip", "link", "set", f"{name}1", "netns", ns.pid)
        sh("ip", "link", "set", f"{name}0", "master", "br-lan", "up")
        for cmd in [["ip", "link", "set", f"{name}1", "address", mac], ["ip", "link", "set", "lo", "up"],
                    ["ip", "addr", "add", f"{ip}/24", "dev", f"{name}1"], ["ip", "link", "set", f"{name}1", "up"],
                    ["ip", "route", "add", "default", "via", "192.168.1.1"]]:
            ns.run(*cmd)
    for cmd in [["ip", "link", "set", "lo", "up"], ["ip", "addr", "add", "203.0.113.1/24", "dev", "w0"],
                ["ip", "link", "set", "w0", "up"],
                # A provider that knows the way to the home network: without
                # the firewall it could reach in.
                ["ip", "route", "add", "192.168.1.0/24", "via", "203.0.113.7"]]:
        provider.run(*cmd)
    sh("ip", "link", "add", "g0", "type", "veth", "peer", "name", "g1")
    sh("ip", "link", "set", "g1", "netns", guest.pid)
    sh("ip", "link", "set", "g0", "master", "br-guest", "up")
    for cmd in [["ip", "link", "set", "g1", "address", GUEST_MAC], ["ip", "link", "set", "lo", "up"],
                ["ip", "addr", "add", "192.168.9.70/24", "dev", "g1"], ["ip", "link", "set", "g1", "up"],
                ["ip", "route", "add", "default", "via", "192.168.9.1"]]:
        guest.run(*cmd)
    # Docker's bridge, with a container on it that publishes a port.
    sh("ip", "link", "add", "docker0", "type", "bridge")
    sh("ip", "addr", "add", "172.17.0.1/16", "dev", "docker0")
    sh("ip", "link", "add", "d0", "type", "veth", "peer", "name", "d1")
    sh("ip", "link", "set", "d1", "netns", docker.pid)
    sh("ip", "link", "set", "d0", "master", "docker0", "up")
    for cmd in [["ip", "link", "set", "lo", "up"], ["ip", "addr", "add", "172.17.0.2/16", "dev", "d1"],
                ["ip", "link", "set", "d1", "up"], ["ip", "route", "add", "default", "via", "172.17.0.1"]]:
        docker.run(*cmd)
    # The router's own IPv6 address at home, and one for a device.
    sh("ip", "-6", "addr", "add", "fd00:1::1/64", "dev", "br-lan", "nodad")
    laptop.run("ip", "-6", "addr", "add", "fd00:1::30/64", "dev", "l1", "nodad")
    for dev in ["lo", "enp1s0", "br-lan", "br-guest", "wg0", "docker0"]:
        sh("ip", "link", "set", dev, "up")
    open("/proc/sys/net/ipv4/ip_forward", "w").write("1")

    servers = [provider.spawn(sys.executable, "-c", SERVER, "9000"), provider.spawn(sys.executable, "-c", SERVER, "23"),
               docker.spawn(sys.executable, "-c", SERVER, "9000"),
               pc.spawn(sys.executable, "-c", SERVER, "9000"), pc.spawn(sys.executable, "-c", SERVER, "22"),
               provider.spawn(sys.executable, "-c", FLOW, "9100"), pc.spawn(sys.executable, "-c", FLOW, "9100"),
               subprocess.Popen([sys.executable, "-c", FLOW, "9101"], stdout=subprocess.PIPE, text=True),
               subprocess.Popen([sys.executable, "-c", FLOW.replace("socket.socket()", "socket.socket(socket.AF_INET6)")
                                 .replace('"0.0.0.0"', '"::"'), "9102"], stdout=subprocess.PIPE, text=True),
               laptop.spawn(sys.executable, "-c", FLOW, "9100")]
    for server in servers:
        server.stdout.readline()

    # Before the rules: the provider can reach into the home network.
    check("without rules, the provider reaches a home device (so the test network works)",
          connect(provider, "192.168.1.10", 22) == "203.0.113.1")

    rules = os.path.join(out, "beacon.nft")
    done = sh(NFT, "-c", "-f", rules, check_=False)
    check("nft accepts the generated rules", done.returncode == 0, done.stderr.strip()[:300])
    sh(NFT, "-f", rules)
    done = sh(NFT, "-f", rules, check_=False)
    check("loading them a second time replaces them cleanly", done.returncode == 0, done.stderr.strip()[:300])

    seen = connect(pc, "203.0.113.1", 9000)
    check("a home device reaches the internet, and appears as the router", seen == "203.0.113.7", str(seen))
    check("the provider can no longer reach into the home network", connect(provider, "192.168.1.10", 22) is None)
    seen = connect(provider, "203.0.113.7", 8096)
    check("a forwarded port reaches the device behind it", seen == "203.0.113.1", str(seen))
    check("a port that is not forwarded is closed", connect(provider, "203.0.113.7", 22) is None)
    # What Docker publishes: its own table translates the port to a container
    # on docker0. Neither the internet nor a guest may get through it; home
    # devices still do.
    docker_nat = os.path.join(work, "docker-nat.nft")
    open(docker_nat, "w").write("""table ip dockerlike {
        chain prerouting { type nat hook prerouting priority dstnat; policy accept;
            ip daddr { 203.0.113.7, 192.168.1.1, 192.168.9.1 } tcp dport 8200 dnat to 172.17.0.2:9000
        }
    }
""")
    sh(NFT, "-f", docker_nat)
    check("a port Docker publishes is closed to the internet", connect(provider, "203.0.113.7", 8200) is None)
    check("a port Docker publishes is closed to guests", connect(guest, "192.168.9.1", 8200) is None)
    seen = connect(laptop, "192.168.1.1", 8200)
    check("a port Docker publishes is open to the home network", seen == "192.168.1.30", str(seen))
    sh(NFT, "delete", "table", "ip", "dockerlike")
    ping = provider.run("ping", "-n", "-c", "1", "-W", "1", "203.0.113.7")
    check("the router does not answer pings from the internet", ping.returncode != 0)
    ping = pc.run("ping", "-n", "-c", "1", "-W", "1", "203.0.113.1")
    check("a home device can ping the internet", ping.returncode == 0, ping.stdout[-200:])
    check("a blocked device cannot reach the internet", connect(camera, "203.0.113.1", 9000) is None)
    check("a blocked device still reaches the home network", connect(camera, "192.168.1.10", 9000) == "192.168.1.80")
    check("the person's own rule is enforced", connect(pc, "203.0.113.1", 23) is None)

    # Bedtime: the set Beacon fills by the clock.
    hold(work, paused=[PC_MAC])
    check("a device in its bedtime is cut off", connect(pc, "203.0.113.1", 9000) is None)
    hold(work)
    check("and is back when it ends", connect(pc, "203.0.113.1", 9000) == "203.0.113.7")

    # The counters Beacon reads, parsed the way beacond parses them. Uploads
    # are counted in the main table; downloads in a bridge table of their own,
    # which only sees what the router itself sends into the home network.
    meter = os.path.join(out, "meter.nft")
    done = sh(NFT, "-f", meter, check_=False)
    check("the per-device download meter loads, twice",
          done.returncode == 0 and sh(NFT, "-f", meter, check_=False).returncode == 0, done.stderr.strip()[:300])

    def downloads():
        return checklib.downloads(NFT).get(PC_MAC, 0)

    connect(pc, "203.0.113.1", 9000)
    down, up = downloads(), checklib.uploads(NFT).get(PC_MAC, 0)
    check("downloads are counted per device, by hardware address", down > 0, str(down))
    check("uploads are counted per device, by hardware address", up > 0, str(up))
    router = subprocess.Popen([sys.executable, "-c", SERVER, "8788"], stdout=subprocess.PIPE, text=True)
    router.stdout.readline()
    connect(camera, "192.168.1.10", 9000)
    connect(pc, "192.168.1.1", 8788)
    router.kill()
    check("traffic inside the home network and with the router is not counted", downloads() == down,
          f"{down} -> {downloads()}")
    connect(provider, "203.0.113.7", 8096)
    check("a connection from the internet to a forwarded port is the device's download", downloads() > down)
    line = checklib.counters(NFT)
    check("the whole line is counted both ways",
          line["line_down"]["bytes"] > 0 and line["line_up"]["bytes"] > 0, str(line))
    check("what the firewall drops is counted", line["wan_dropped"]["packets"] > 0, str(line))

    # Speed limits, measured where the data arrives. The meter is loaded,
    # so downloads are held too.
    for way, kbytes in [("down", 1000), ("up", 250)]:
        got = speed(pc, way, "203.0.113.1", 9100)
        check(f"a device's own limit holds it {way} ({got:.0f} kB/s, limit {kbytes})", near(got, kbytes))
    for way in ["down", "up"]:
        got = speed(laptop, way, "203.0.113.1", 9100)
        check(f"a device without its own limit is held to the house default {way} ({got:.0f} kB/s)", near(got, 500))
    laptop.run("ip", "-4", "addr", "flush", "dev", "l1")
    laptop.run("ip", "addr", "add", "192.168.1.31/24", "dev", "l1")
    laptop.run("ip", "route", "add", "default", "via", "192.168.1.1")
    got = speed(laptop, "down", "203.0.113.1", 9100)
    check(f"a device that changes its address keeps its limit ({got:.0f} kB/s)", near(got, 500))
    got = speed(nas, "down", "203.0.113.1", 9100)
    check(f"a device marked unlimited is not held to the default ({got:.0f} kB/s)", got > 3 * 1.6 * 500)
    got = speed(guest, "down", "203.0.113.1", 9100)
    check(f"a guest is held to the house default ({got:.0f} kB/s)", near(got, 500))
    # Only what is forwarded from the internet is limited. What comes from
    # the router itself, whatever its address (its internet address, its
    # IPv6 one, the VPN's), is not.
    for name, measured in [
            ("from the router's internet address", lambda: speed(laptop, "down", "203.0.113.7", 9101)),
            ("from the router's own IPv6 address", lambda: speed(laptop, "down", "fd00:1::1", 9102)),
            ("sent by the router from the VPN's address", lambda: speed(Router(), "up", "192.168.1.31", 9100, src="10.8.0.1"))]:
        got = measured()
        check(f"traffic {name} to a limited device is not limited ({got:.0f} kB/s)", got > 10 * 1000)
    hold(work, slowed=[LAPTOP_MAC, NAS_MAC])
    got = speed(laptop, "down", "203.0.113.1", 9100)
    check(f"the data budget's slowing holds a device under its limit ({got:.0f} kB/s)", near(got, 250))
    got = speed(laptop, "up", "203.0.113.1", 9100)
    check(f"both ways ({got:.0f} kB/s)", near(got, 250))
    # The slowing is from the set: an unlimited device is never put in it,
    # but if it were, it would be slowed too.
    got = speed(nas, "down", "203.0.113.1", 9100)
    check(f"slowing is by the set, whatever the device's own setting ({got:.0f} kB/s)", near(got, 250))
    # Limited, slowed and paused at once: home and the router are untouched.
    hold(work, paused=[PC_MAC, LAPTOP_MAC], slowed=[PC_MAC, LAPTOP_MAC])
    check("a paused device cannot reach the internet", connect(laptop, "203.0.113.1", 9000) is None)
    for name, host, port in [("the router", "192.168.1.1", 9101), ("another device at home", "192.168.1.10", 9100)]:
        got = speed(laptop, "down", host, port, secs=2)
        check(f"a limited, slowed and paused device still reaches {name} at full speed ({got:.0f} kB/s)", got > 10 * 1000)
    got = speed(pc, "down", "192.168.1.1", 9101, secs=2)
    check(f"and the router reaches it at full speed ({got:.0f} kB/s)", got > 10 * 1000)

    # Docker's forwarding policy.
    sh(NFT, "add", "table", "ip", "filter")
    sh(NFT, "add", "chain", "ip", "filter", "DOCKER-USER")
    done = sh(NFT, "-f", os.path.join(out, "docker.nft"), check_=False)
    check("the Docker companion rules load, twice",
          done.returncode == 0 and sh(NFT, "-f", os.path.join(out, "docker.nft"), check_=False).returncode == 0,
          done.stderr.strip()[:300])

    # DNS and the lease settings, in a real dnsmasq.
    conf = os.path.join(out, "dnsmasq.conf")
    done = sh(DNSMASQ, "--test", f"--conf-file={conf}", check_=False)
    check("dnsmasq accepts the generated settings", done.returncode == 0, done.stderr.strip()[:300])
    # --no-daemon, where beacond uses --keep-in-foreground: it skips the
    # change of user, which a namespace like this one does not allow.
    daemon = subprocess.Popen([DNSMASQ, "--no-daemon", f"--conf-file={conf}",
                               f"--pid-file={os.path.join(run, 'dnsmasq.pid')}"], stderr=subprocess.PIPE, text=True)
    time.sleep(1.0)
    alive = daemon.poll() is None
    check("dnsmasq starts and stays up", alive, "" if alive else daemon.stderr.read()[-400:])
    if alive:
        check("the router's own name resolves", dns("192.168.1.1", "router.lan") == "192.168.1.1", dns("192.168.1.1", "router.lan"))
        check("a local name resolves", dns("192.168.1.1", "nas.lan") == "192.168.1.10")
        answer = dns("192.168.1.1", "ads.example")
        check("a blocked name goes nowhere", answer == "0.0.0.0", answer)
        asked = laptop.py(f"import socket; s=socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.settimeout(3); "
                          f"s.sendto(bytes.fromhex('{DNS_QUERY.hex()}'), ('192.168.1.1', 53)); print(len(s.recv(512)))")
        check("a limited, slowed and paused device still gets DNS from the router", asked.stdout.strip().isdigit(), asked.stderr[-200:])
        time.sleep(0.3)
        log = open(os.path.join(run, "dns.log")).read()
        check("lookups are logged in the form Beacon reads",
              "query[A] ads.example from 192.168.1.1" in log and "config ads.example is 0.0.0.0" in log, log[-400:])
        daemon.terminate()

    for server in servers:
        server.kill()
    for ns in (provider, pc, camera, laptop, nas, guest, docker):
        ns.proc.kill()
    shutil.rmtree(work, ignore_errors=True)
    failed = results.count(False)
    print(f"\n{len(results) - failed} ok, {failed} fail")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    for tool, what in [(NFT, "nft"), (DNSMASQ, "dnsmasq")]:
        if not tool:
            sys.exit(f"{what} is not installed (or set {what.upper()} to its path).")
    if not os.path.exists(BEACOND):
        sys.exit(f"{BEACOND} is missing; run cargo build -p beacond")
    if os.environ.get("BEACON_IN_NS") != "1":
        os.execvpe("unshare", ["unshare", "-rn", sys.executable, os.path.abspath(__file__)],
                   {**os.environ, "BEACON_IN_NS": "1", "NFT": NFT, "DNSMASQ": DNSMASQ})
    main()
