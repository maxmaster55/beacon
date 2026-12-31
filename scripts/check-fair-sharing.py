#!/usr/bin/env python3
"""Fair sharing with the modem on the home subnet, for real: beacond as root
with systemd-networkd, nftables and CAKE, on a machine made of namespaces.

A modem with Wi-Fi of its own is on one port of the router, an access point
on the other. Behind the modem is a slow line (21 Mb/s down, 2.8 up) with
the long queue such modems have, and a host on the internet.

Usage, from the project root, after `cargo build -p beacond`:

    sudo python3 scripts/check-fair-sharing.py              # both parts
    sudo python3 scripts/check-fair-sharing.py --only speed  # what is held to which speed
    sudo python3 scripts/check-fair-sharing.py --only clean  # what is left behind: nothing

Nothing outside the namespaces is touched. Needs what check-net-apply.py
needs, `ethtool`, and a kernel with CAKE, ifb, prio, flower and mirred, which
Ubuntu's has.
"""
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
_spec = importlib.util.spec_from_file_location("check_net_apply", os.path.join(ROOT, "scripts", "check-net-apply.py"))
net = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(net)
run, until, rules, base = net.run, net.until, net.load("check-net-rules"), net.load("checklib")
check = base.check

HOST, ROUTER, MODEM = "203.0.113.1", "10.10.10.254", "10.10.10.1"
PC, PHONE = "10.10.10.50", "10.10.10.60"  # behind the access point; on the modem's own Wi-Fi
PC_MAC, PHONE_MAC = "02:00:00:00:00:50", "02:00:00:00:00:60"
CONTAINER = "172.17.0.2"
LINE_DOWN, LINE_UP = 21, 2.8  # Mb/s
SHARE = 0.85  # what Beacon keeps the line to
DOWN_QUEUE = "beacon-down"

# Many connections at once, each as fast as it can, for `secs` seconds.
CROWD = """
import socket, sys, threading, time
way, host, port, count, secs = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4]), float(sys.argv[5])
end = time.time() + secs
def flow():
    try:
        s = socket.create_connection((host, port), timeout=5); s.settimeout(1)
        s.sendall(b"g" if way == "down" else b"p")
        while time.time() < end:
            try: s.recv(65536) if way == "down" else s.send(b"x" * 16384)
            except socket.timeout: pass
        s.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, b"\\1\\0\\0\\0\\0\\0\\0\\0"); s.close()
    except OSError: pass
flows = [threading.Thread(target=flow) for _ in range(count)]
[f.start() for f in flows]; [f.join() for f in flows]
"""
# Takes datagrams, whose first letter says which device sent them, and says
# how many bytes there were of each.
TALLY = """
import json, socket, sys
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.bind(("0.0.0.0", int(sys.argv[1])))
s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4000000)
print("ready", flush=True); seen = {}
while True:
    data, who = s.recvfrom(2000)
    if data == b"?": s.sendto(json.dumps(seen).encode(), who); seen = {}
    else: seen[data[:1].decode()] = seen.get(data[:1].decode(), 0) + len(data)
"""
# `count` flows of datagrams that do not slow down for anyone, `rate` Mb/s
# together, for `secs` seconds.
FLOOD = """
import socket, sys, time
letter, host, port, count, rate, secs = sys.argv[1].encode(), sys.argv[2], int(sys.argv[3]), int(sys.argv[4]), float(sys.argv[5]), float(sys.argv[6])
flows = [socket.socket(socket.AF_INET, socket.SOCK_DGRAM) for _ in range(count)]
[s.connect((host, port)) for s in flows]
start = time.time(); sent = 0
while time.time() < start + secs:
    while sent * 1200 * 8 < (time.time() - start) * rate * 1e6:
        try: flows[sent % count].send(letter * 1200)
        except OSError: pass
        sent += 1
    time.sleep(0.002)
"""
# Sends `count` packets that are nobody's internet traffic: to everyone at
# home, to a multicast group, and what a device without an address sends.
NOISE = """
import socket, sys
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1)
s.setsockopt(socket.SOL_SOCKET, socket.SO_BINDTODEVICE, sys.argv[1].encode())
for _ in range(int(sys.argv[2])):
    for to in ("10.10.10.255", "255.255.255.255", "239.255.255.250"): s.sendto(b"x" * 900, (to, 6771))
"""


def must(done):
    if done.returncode:
        raise SystemExit(f"{' '.join(done.args)}: {done.stderr.strip()}")
    return done


def qdiscs():
    return json.loads(must(run("tc", "-s", "-j", "qdisc", "show")).stdout)


def traces():
    """Every queue, filter and ifb device on the machine, in a form that is
    the same each time they are the same. The kernel numbers some itself."""
    seen = []
    for q in qdiscs():
        options = {k: v for k, v in q["options"].items() if k in ("bandwidth", "flowmode", "nat", "ingress", "bands")}
        handle = "" if q["handle"].startswith("8") else q["handle"]
        seen.append(f"{q['dev']} {q['kind']} {handle} {q.get('parent', 'root')} {q.get('ingress_block', '')} {options}")
        for at in (["ingress"], ["egress"], []):
            text = run("tc", "filter", "show", "dev", q["dev"], *at).stdout
            seen += [f"{q['dev']} {at}: {line}" for line in text.splitlines() if "index" not in line]
    seen += [f"ifb {line.split(':')[1]}" for line in run("ip", "-o", "link", "show", "type", "ifb").stdout.splitlines()]
    return sorted(set(seen))


def cakes():
    """The CAKE queues, by the port they are on."""
    return {q["dev"]: q for q in qdiscs() if q["kind"] == "cake"}


def cakes_by_text():
    """The ports with a CAKE queue, where `tc` has no JSON to give."""
    return re.findall(r"^qdisc cake \S+ dev (\S+)", must(run("tc", "qdisc", "show")).stdout, re.M)


def through(what="packets"):
    """Packets, or bytes, each CAKE queue has let through: up, down."""
    return tuple(cakes().get(dev, {}).get(what, 0) for dev in ("wan0", DOWN_QUEUE))


def over_the_line():
    """Bytes the router sent to and had from the internet: up, down. Its
    firewall counts them, wherever they come from and go to."""
    seen = base.counters(rules.NFT)
    return seen["line_up"]["bytes"], seen["line_down"]["bytes"]


def over_the_provider(house):
    """Bytes the provider has sent down the line. An interface counts 14 more
    for each packet than the packet is long."""
    seen = json.loads(must(house.modem.run("ip", "-j", "-s", "link", "show", "uplink")).stdout)[0]["stats64"]["rx"]
    return seen["bytes"] - 14 * seen["packets"]


def pings(ns, host, count=25):
    """Average and worst round trip in milliseconds, and the share lost."""
    out = ns.run("ping", "-n", "-i", "0.2", "-c", str(count), host).stdout
    lost = float(re.search(r"([\d.]+)% packet loss", out)[1])
    times = re.search(r"= [\d.]+/([\d.]+)/([\d.]+)/", out)
    return (float(times[1]), float(times[2]), lost) if times else (9999.0, 9999.0, lost)


class House:
    """The router, where this script runs, and everything around it."""

    def __init__(self, work):
        self.work = work
        self.modem, self.pc, self.phone, self.internet, self.container = (rules.Ns() for _ in range(5))
        self.running = []
        self.wire("wan0", None, "lanport", self.modem)
        self.wire("lan0", None, "eth0", self.pc)
        self.wire("spare0", None, "spare1", self.modem)
        self.wire("wifi", self.modem, "eth0", self.phone)
        self.wire("uplink", self.modem, "isp", self.internet)
        self.wire("docker1", None, "eth0", self.container)
        for command in (
            "ip link add home type bridge", f"ip addr add {MODEM}/24 dev home",
            "ip link set lanport master home", "ip link set wifi master home", "ip link set home up",
            "ip addr add 203.0.113.2/24 dev uplink",
        ):
            must(self.modem.run(*command.split()))
        self.modem.py("open('/proc/sys/net/ipv4/ip_forward','w').write('1')")
        must(self.modem.run("nft", "-f", "-", input='table ip modem { chain nat { type nat hook postrouting priority srcnat; oifname "uplink" masquerade; }; }'))
        must(self.internet.run("ip", "addr", "add", f"{HOST}/24", "dev", "isp"))
        for ns, address, mac in ((self.pc, PC, PC_MAC), (self.phone, PHONE, PHONE_MAC)):
            must(ns.run("ip", "link", "set", "eth0", "address", mac))
            must(ns.run("ip", "addr", "add", f"{address}/24", "dev", "eth0"))
            must(ns.run("ip", "route", "add", "default", "via", ROUTER))
        # A container behind Docker's bridge, with Docker's own translation.
        for command in ("ip link add docker0 type bridge", "ip addr add 172.17.0.1/16 dev docker0",
                        "ip link set docker0 up", "ip link set docker1 master docker0"):
            must(run(*command.split()))
        must(self.container.run("ip", "addr", "add", f"{CONTAINER}/16", "dev", "eth0"))
        must(self.container.run("ip", "route", "add", "default", "via", "172.17.0.1"))
        # The provider's line: both ways slow, with room for a long queue.
        must(self.modem.run("tc", "qdisc", "add", "dev", "uplink", "root", "netem", "delay", "20ms",
                            "rate", f"{int(LINE_UP * 1000)}kbit", "limit", "100"))
        must(self.internet.run("tc", "qdisc", "add", "dev", "isp", "root", "netem", "delay", "20ms",
                               "rate", f"{LINE_DOWN * 1000}kbit", "limit", "600"))
        for ns in (self.internet, self.pc, self.phone):
            self.serve(ns, rules.FLOW, "9100")
        self.serve(None, rules.FLOW, "9100")
        self.serve(self.internet, TALLY, "9200")

    @staticmethod
    def wire(a, a_ns, b, b_ns):
        """A cable. Its packets are the size a real one carries, or a queue
        that counts packets would hold forty times what it should."""
        must(run("ip", "link", "add", "tmp-a", "type", "veth", "peer", "name", "tmp-b"))
        for tmp, name, ns in (("tmp-a", a, a_ns), ("tmp-b", b, b_ns)):
            must(run("ethtool", "-K", tmp, "tso", "off", "gso", "off", "gro", "off"))
            if ns:
                must(run("ip", "link", "set", tmp, "netns", ns.pid))
            do = ns.run if ns else run
            must(do("ip", "link", "set", tmp, "name", name))
            must(do("ip", "link", "set", name, "up"))
            must(do("ip", "link", "set", "lo", "up"))

    def serve(self, ns, code, *args):
        proc = ns.spawn(sys.executable, "-c", code, *args) if ns else \
            subprocess.Popen([sys.executable, "-c", code, *args], stdout=subprocess.PIPE, text=True)
        proc.stdout.readline()
        self.running.append(proc)

    def crowd(self, ns, way, count, secs, host=HOST):
        """Starts `count` connections from `ns` that use all they can get."""
        args = [sys.executable, "-c", CROWD, way, host, "9100", str(count), str(secs)]
        return ns.spawn(*args) if ns else subprocess.Popen(args)

    def pings_while_full(self, way):
        """Ping from the access point's side while the other fills the line."""
        load = self.crowd(self.phone, way, 4, 8)
        time.sleep(3)
        seen = pings(self.pc, HOST)
        load.wait()
        time.sleep(1.5)
        return seen

    def tallied(self):
        ask = f"import socket; s=socket.socket(2,2); s.settimeout(5); s.sendto(b'?',('127.0.0.1',9200)); print(s.recv(999).decode())"
        return json.loads(must(self.internet.py(ask)).stdout)

    def share_of_one_up(self):
        """What a device with one connection gets of a full upload, while
        another uses eight. Neither holds back, so it is the queue that decides."""
        flood = [sys.executable, "-c", FLOOD]
        loads = [self.pc.spawn(*flood, "m", HOST, "9200", "8", "8", "8"), self.phone.spawn(*flood, "o", HOST, "9200", "1", "3", "8")]
        time.sleep(3)
        self.tallied()
        time.sleep(4)
        seen = self.tallied()
        for load in loads:
            load.wait()
        time.sleep(1.5)
        return part(seen.get("o", 0), sum(seen.values()))

    def share_of_one_down(self):
        """The same for downloads, of senders that slow down when they
        should: others only fill the provider's queue."""
        loads = [self.crowd(self.pc, "down", 8, 9), self.crowd(self.phone, "down", 1, 9)]
        time.sleep(3)
        start = base.downloads(rules.NFT)
        time.sleep(5)
        end = base.downloads(rules.NFT)
        for load in loads:
            load.wait()
        time.sleep(1.5)
        one, many = (end.get(mac, 0) - start.get(mac, 0) for mac in (PHONE_MAC, PC_MAC))
        return part(one, one + many)

    def stop(self):
        for proc in self.running:
            proc.kill()
        for ns in (self.modem, self.pc, self.phone, self.internet, self.container):
            ns.proc.kill()


class Beacon:
    def __init__(self, work, port):
        self.data, self.port, self.cookie, self.path = os.path.join(work, "data"), port, None, os.environ["PATH"]
        self.log = open(os.path.join(work, "beacond.log"), "w")
        self.start()
        _, _, cookie = base.request(port, "POST", "/api/setup", {"password": base.PASSWORD})
        self.cookie = cookie.split(";")[0]
        self.connect()

    def start(self):
        self.log.write("--- start\n")
        self.log.flush()
        env = {**os.environ, "BEACON_CONFIRM_SECS": "8", "PATH": self.path}
        self.proc = subprocess.Popen([net.BEACOND, "--bind", f"127.0.0.1:{self.port}", "--web", os.path.join(ROOT, "web"),
                                      "--data", self.data], stderr=self.log, env=env)
        until(lambda: "open http" in self.text().rsplit("--- start", 1)[-1], 30)

    def text(self):
        return open(self.log.name).read()

    def kill(self):
        self.proc.kill()
        self.proc.wait()

    def connect(self):
        self.ws = base.Socket(self.port, self.cookie)
        self.staged = self.ws.of("staged")
        self.version = None

    def downloaded(self):
        """Bytes from the internet today, as Beacon counts them."""
        self.connect()  # An open one has old counts waiting to be read.
        self.ws.wait(lambda m: m["type"] == "snapshot", 10)
        return self.ws.wait(lambda m: m["type"] == "snapshot", 10)["internet"]["today_down"]

    def apply(self, change, keep=True):
        """Applies a change to the settings. Returns why it was refused, or None."""
        self.ws.pending.clear()
        config = json.loads(json.dumps(self.staged["draft"]))
        change(config)
        self.ws.send({"type": "set_draft", "config": config})
        said = self.ws.wait(lambda m: m["type"] == "staged" or m["type"] == "error", 20)
        if said is None or said["type"] == "error":
            return str(said)
        self.staged = said
        self.ws.send({"type": "apply"})
        said = self.ws.wait(lambda m: m["type"] == "error" or (m["type"] == "staged" and m["confirm"] is not None), 60)
        if said is None or said["type"] == "error":
            return str(said)
        self.staged = said
        if keep:
            self.ws.send({"type": "keep"})
            self.staged = self.ws.wait(lambda m: m["type"] == "staged" and m["confirm"] is None, 20)
        return None


def shared(config):
    config["wan"].update(iface="wan0", mode="shared", gateway=MODEM, ipv6=False)
    config["lan"].update(ifaces=["lan0"], address=ROUTER)
    config["dhcp"].update(start="10.10.10.100", end="10.10.10.200")
    config["dns"].update(upstream=[HOST], block_ads=False, block_adult=False)


def sharing(on, down=LINE_DOWN, up=LINE_UP):
    return lambda config: config["qos"].update(enabled=on, down_mbit=down, up_mbit=up)


def mbit(ns, way, host, secs=5):
    """The speed of one connection between `ns` (`None`: the router) and `host`."""
    return rules.speed(ns or rules.Router(), way, host, 9100, secs) * 8 / 1000


def part(count, total):
    return count / total if total else 0.0


def speeds(house, beacon):
    before = {name: mbit(ns, "down", host, 3) for name, ns, host in LOCAL(house)}
    idle = pings(house.pc, HOST, 10)[0]
    for way in ("up", "down"):
        avg, worst, lost = house.pings_while_full(way)
        check(f"without sharing, a line full {way} makes ping rise by over 100 ms (so this tests something)", avg > idle + 100,
              f"{idle:.0f} to {avg:.0f} ms, worst {worst:.0f}")

    why = beacon.apply(sharing(True))
    check("fair sharing takes a speed of 2.8 Mb/s", why is None, why or "")
    rates = {dev: round(q["options"]["bandwidth"] * 8 / 1000) for dev, q in cakes().items()}
    check("both directions have a queue, at 85% of the line", rates == {"wan0": 2380, DOWN_QUEUE: 17850}, rates)

    for way in ("up", "down"):
        avg, worst, lost = house.pings_while_full(way)
        check(f"with it, ping rises by less than 30 ms while the line is full {way}", avg < idle + 30 and lost <= 8,
              f"{idle:.0f} to {avg:.0f} ms, worst {worst:.0f}, {lost:.0f}% lost")

    for name, ns in (("a device behind the access point", house.pc), ("a device on the modem's own Wi-Fi", house.phone),
                     ("the router itself", None), ("a container", house.container)):
        for way, line in (("up", LINE_UP), ("down", LINE_DOWN)):
            start = through("bytes") + over_the_line()
            got = mbit(ns, way, HOST)
            most = line * SHARE
            check(f"{name} is held to the line's share {way}, and gets it", 0.75 * most < got < most, f"{got:.2f} of {most:.2f} Mb/s")
            time.sleep(0.5)
            up, down, line_up, line_down = (b - a for a, b in zip(start, through("bytes") + over_the_line()))
            # The queues count 14 bytes more for each packet. What they drop
            # on the way up, the firewall has counted.
            fits = 0.9 < part(up, line_up) < 1.3 and 1 <= part(down, line_down) < 1.3
            check("  every byte of it passes one queue, once", fits, f"up {up} of {line_up}, down {down} of {line_down}")

    for name, ns, host in LOCAL(house):
        start = through()
        got = mbit(ns, "down", host, 3)
        used = sum(b - a for a, b in zip(start, through()))
        check(f"{name} is as fast as before", got > 0.6 * before[name] and got > 2 * LINE_DOWN, f"{before[name]:.0f}, now {got:.0f} Mb/s")
        check("  and passes neither queue", used < 60, f"{used} packets")

    # Sixty connections make the queue drop a good deal. The provider bills it.
    time.sleep(4)
    start, line = (over_the_provider(house), beacon.downloaded()), over_the_line()[1]
    house.crowd(house.pc, "down", 60, 6).wait()
    time.sleep(5)
    billed, counted = over_the_provider(house) - start[0], beacon.downloaded() - start[1]
    check("the data budget counts what the download queue drops, too", 0.98 < part(counted, billed) < 1.02,
          f"{counted} of {billed}; past the queue came {over_the_line()[1] - line}")

    start = through()
    for ns in (house.pc, house.phone):
        must(ns.py(NOISE.replace("sys.argv[1]", "'eth0'").replace("sys.argv[2]", "200"), timeout=30))
    run("ip", "neigh", "flush", "dev", "br-lan")
    used = [b - a for a, b in zip(start, through())]
    check("broadcast and multicast pass neither queue", max(used) < 60, used)

    # One device with eight connections, against one with a single one.
    for way, mine in (("up", house.share_of_one_up()), ("down", house.share_of_one_down())):
        check(f"one connection has its device's half of the line {way}, against eight of another", 0.42 < mine < 0.58, f"{mine:.0%}")
    must(run("tc", "qdisc", "change", "dev", "wan0", "parent", "bea:1", "cake", "nonat"))
    mine = house.share_of_one_up()
    check("without `nat` it would not (so this tests something)", mine < 0.3, f"{mine:.0%}")


def LOCAL(house):
    """Who fetches from whom at home: name, who, from where."""
    return [("a copy from the modem's Wi-Fi to the access point", house.pc, PHONE),
            ("a copy from the access point to the modem's Wi-Fi", house.phone, PC),
            ("a copy from the router to the modem's Wi-Fi", house.phone, ROUTER),
            ("a copy from the router to the access point", house.pc, ROUTER)]


def cleans(house, beacon):
    bare = traces()
    check("without fair sharing no queue is Beacon's", not cakes() and not net.exists(DOWN_QUEUE))

    def on(config):
        sharing(True)(config)

    def off(config):
        sharing(False)(config)

    def is_bare(name):
        now = until(lambda: (lambda t: t if t == bare else None)(traces()), 6) or traces()
        check(name, now == bare, sorted(set(now) ^ set(bare)))

    check("it is applied, and kept", beacon.apply(on) is None)
    full = traces()
    check("it has two queues", set(cakes()) == {"wan0", DOWN_QUEUE}, list(cakes()))
    beacon.apply(lambda c: c["wan"].update(ping=True))
    check("applying again gives the same", traces() == full, sorted(set(traces()) ^ set(full)))
    beacon.kill()
    check("the queues outlive a beacond that is killed (so this tests something)", traces() == full)
    beacon.start()
    beacon.connect()
    check("and are the same once the next has started", until(lambda: traces() == full, 20), sorted(set(traces()) ^ set(full)))
    check("which holds uploads", 0.75 * 2.38 < mbit(house.pc, "up", HOST, 4) < 2.38)

    for command in ("ip link set wan0 down", "ip link set wan0 up", "networkctl reconfigure wan0"):
        must(run(*command.split()))
        time.sleep(1)
    again = until(lambda: pings(house.pc, HOST, 1)[2] == 0, 20)
    check("a cable pulled and put back changes nothing", again and traces() == full, sorted(set(traces()) ^ set(full)))
    for how, command in (("switched off", ["ip", "link", "set", DOWN_QUEUE, "down"]), ("deleted", ["ip", "link", "delete", DOWN_QUEUE])):
        must(run(*command))
        again = until(lambda: pings(house.pc, HOST, 1)[2] == 0 and traces() == full, 12)
        check(f"a download queue that something {how} is put back", again, sorted(set(traces()) ^ set(full)))

    beacon.apply(off)
    is_bare("switching it off leaves nothing behind")
    # `tc` cannot put a queue of this kind in JSON, whichever port it is on.
    beacon.apply(on)
    must(run("tc", "qdisc", "add", "dev", "spare0", "root", "hfsc", "default", "1"))
    beacon.apply(lambda c: c["wan"].update(ping=False))
    check("a strange queue on another port changes nothing", set(cakes_by_text()) == {"wan0", DOWN_QUEUE} and pings(house.pc, HOST, 3)[2] == 0)
    beacon.apply(off)
    check("  nor does it when switching off", not cakes_by_text() and not net.exists(DOWN_QUEUE) and pings(house.pc, HOST, 3)[2] == 0)
    must(run("tc", "qdisc", "del", "dev", "spare0", "root"))
    is_bare("  and nothing is left behind")
    beacon.apply(lambda c: c["wan"].update(ping=True))
    beacon.apply(on, keep=False)
    check("it waits for Keep", set(cakes()) == {"wan0", DOWN_QUEUE})
    beacon.staged = beacon.ws.wait(lambda m: m["type"] == "staged" and m["confirm"] is None, 30)
    is_bare("without Keep nothing is left behind either")

    # Someone else's queue or filters are in the way.
    for name, add, remove in (("filters", "clsact", "clsact"), ("queue", "root handle 77: pfifo", "root")):
        must(run("tc", "qdisc", "add", "dev", "wan0", *add.split()))
        theirs = traces()
        why = beacon.apply(on)
        check(f"someone else's {name} on the port: it is refused, and says why", why and "other than Beacon" in why, why)
        check("  and theirs is all there is", traces() == theirs, sorted(set(traces()) ^ set(theirs)))
        check("  and the home still has internet", pings(house.pc, HOST, 3)[2] < 50)
        must(run("tc", "qdisc", "del", "dev", "wan0", *remove.split()))
    # A `tc` that fails half way.
    shim = os.path.join(beacon.data, "shim")
    os.makedirs(shim)
    with open(os.path.join(shim, "tc"), "w") as file:
        file.write(f'#!/bin/sh\ncase "$*" in *mirred*) echo "Error: no such luck." >&2; exit 2;; esac\nexec {shutil.which("tc")} "$@"\n')
    os.chmod(file.name, 0o755)
    beacon.kill()
    beacon.path = f"{shim}:{beacon.path}"
    beacon.start()
    beacon.connect()
    is_bare("a new start leaves things as they are")
    why = beacon.apply(on)
    check("a `tc` that fails half way is an error", why and "no such luck" in why, why)
    is_bare("  and leaves nothing half done")
    beacon.kill()
    beacon.path = beacon.path.split(":", 1)[1]
    beacon.start()
    beacon.connect()

    # Another port, another way of connecting, and back.
    beacon.apply(on)
    beacon.apply(lambda c: (c["wan"].update(iface="spare0"), c["lan"].update(ifaces=["lan0", "wan0"])))
    moved = [line.replace("spare0", "wan0") for line in traces() if line.startswith("spare0")]
    check("on another port the queues are there, and only there",
          moved == [line for line in full if line.startswith("wan0")] and set(cakes()) == {"spare0", DOWN_QUEUE}, traces())
    beacon.apply(shared)
    check("and back again", traces() == full, sorted(set(traces()) ^ set(full)))
    beacon.apply(lambda c: c["wan"].update(mode="dhcp"))
    whole = {dev: (q.get("root"), round(q["options"]["bandwidth"] * 8 / 1000)) for dev, q in cakes().items()}
    check("with DHCP each port has one CAKE queue, as before", whole == {"wan0": (True, 2660), "br-lan": (True, 19950)}, whole)
    check("  and nothing of the shared subnet's", not net.exists(DOWN_QUEUE) and "bea:" not in str(traces()) and "3050" not in str(traces()))
    beacon.kill()
    beacon.start()
    beacon.connect()
    beacon.apply(lambda c: (shared(c), off(c)))
    is_bare("back to the shared subnet without fair sharing, nothing is left of DHCP's")
    # What a Beacon before this one put on the home bridge.
    must(run("tc", "qdisc", "replace", "dev", "br-lan", "root", "cake", "bandwidth", "19mbit"))
    beacon.kill()
    beacon.start()
    beacon.connect()
    is_bare("an earlier Beacon's queue on the home bridge is taken away")
    beacon.apply(on)
    beacon.apply(lambda c: c["wan"].update(iface=""))
    left = [line for line in traces() if any(word in line for word in ("cake", "prio", "3050", "bea:", "ifb"))]
    check("when Beacon stops being the router, nothing is left", not left, left)


def main(name):
    networkd = net.machine()
    work = tempfile.mkdtemp(prefix="beacon-sharing-")
    house = House(work)
    beacon = None
    try:
        beacon = Beacon(work, base.free_port())
        why = beacon.apply(shared)
        check("the shared subnet is set up", why is None, why or "")
        ready = until(lambda: pings(house.pc, HOST, 1)[2] == 0 and pings(house.phone, HOST, 1)[2] == 0
                      and pings(house.container, HOST, 1)[2] == 0, 30)
        check("both sides, and a container, reach the internet through it", ready)
        {"speed": speeds, "clean": cleans}[name](house, beacon)
    finally:
        if beacon:
            beacon.kill()
            if base.failed:
                print("--- beacond output ---")
                print(beacon.text()[-3000:])
        networkd.kill()
        house.stop()
        shutil.rmtree(work, ignore_errors=True)
    print(f"\n{name}: {'FAILED' if base.failed else 'all ok'}")
    sys.exit(1 if base.failed else 0)


if __name__ == "__main__":
    if os.geteuid() != 0:
        sys.exit("check-fair-sharing: run it as root; it works in namespaces of its own")
    missing = [t for t in ("nft", "tc", "ip", "dnsmasq", "unshare", "nsenter", "dbus-daemon", "networkctl", "ethtool") if not shutil.which(t)]
    if missing or not os.path.exists(net.NETWORKD):
        sys.exit(f"check-fair-sharing: not installed: {', '.join(missing) or 'systemd-networkd'}")
    if not os.path.exists(net.BEACOND):
        sys.exit(f"{net.BEACOND} is missing; run cargo build -p beacond")
    parts = sys.argv[2:] if sys.argv[1:2] == ["--only"] else ["speed", "clean"]
    if os.environ.get("BEACON_IN_NS") != "1":
        # Each part has a machine of its own.
        os.environ["BEACON_IN_NS"] = "1"
        again = ["unshare", "--net", "--mount", "--pid", "--fork", "--kill-child", "--mount-proc", sys.executable, os.path.abspath(__file__)]
        sys.exit(any([subprocess.run([*again, "--only", part]).returncode for part in parts]))
    main(parts[0])
