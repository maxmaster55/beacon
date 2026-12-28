#!/usr/bin/env python3
"""Gets past a pretend provider's filter for real: beacond as root with
systemd-networkd and nftables, in namespaces, a PC at home and a website
that speaks TLS. The filter between them reads what passes, and cuts off
every connection in which it finds the name of a blocked site.

Usage, from the project root, after `cargo build -p beacond`:

    sudo python3 scripts/check-disguise.py

Nothing outside the namespaces is touched. Needs what check-net-apply.py
needs, `ethtool`, `openssl`, and a kernel with nftables' `queue`
(CONFIG_NFT_QUEUE), which every distribution's has.
"""
import importlib.util
import os
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
_spec = importlib.util.spec_from_file_location("check_net_apply", os.path.join(ROOT, "scripts", "check-net-apply.py"))
net = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(net)
run, until = net.run, net.until

HOME, SITE, HOME6, SITE6 = "203.0.113.7", "203.0.113.1", "2001:db8:1::7", "2001:db8:1::1"
PC6, ROUTER6 = "2001:db8:2::10", "2001:db8:2::1"
BLOCKED, FREE, BIG = "www.blocked.example", "www.free.example", 3_000_000

# Says who asked, or takes what is sent and says how much it was.
HTTPS = """
import http.server, socket, ssl, sys
class Page(http.server.BaseHTTPRequestHandler):
    def answer(self, text):
        self.send_response(200); self.end_headers(); self.wfile.write(text.encode())
    def do_GET(self): self.answer(self.client_address[0].removeprefix("::ffff:"))
    def do_POST(self):
        left = size = int(self.headers["Content-Length"])
        while left: left -= len(self.rfile.read(min(left, 65536)))
        self.answer(str(size))
    def log_message(self, *a): pass
class Server(http.server.ThreadingHTTPServer):
    address_family = socket.AF_INET6
    def handle_error(self, *a): pass
    def finish_request(self, sock, address):
        sock.settimeout(20)
        super().finish_request(context.wrap_socket(sock, server_side=True), address)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(sys.argv[1], sys.argv[2])
server = Server(("::", 443), Page)
print("ready", flush=True)
server.serve_forever()
"""

# Passes everything from one port to the other, but for connections in
# which it found the name. How it looks for it is in the file it is given:
# `packet`, in each packet by itself; `arrival`, in what a connection said,
# in the order it came; `stream`, in what it said, put in order as TCP does,
# where the first to say something counts.
FILTER = """
import select, socket, sys
name, mode = sys.argv[1].encode(), sys.argv[2]
a, b = (socket.socket(socket.AF_PACKET, socket.SOCK_RAW, socket.htons(3)) for _ in "ab")
a.bind(("f0", 0)); b.bind(("f1", 0))
for s in (a, b): s.setsockopt(263, 23, 1)  # not what we send ourselves
said, began, cut = {}, {}, set()
def found(how, flow, seq, data):
    if how == "packet": return name in data
    if how == "arrival":
        said[flow] = said.get(flow, b"") + data
        return name in said[flow]
    have = said.setdefault(flow, {})
    for i, byte in enumerate(data[:4000]): have.setdefault((seq + i - began[flow]) % 2**32, byte)
    line = bytearray()
    while len(line) in have: line.append(have[len(line)])
    return name in line
print("ready", flush=True)
while True:
    for s in select.select([a, b], [], [])[0]:
        frame = s.recv(65535)
        kind = frame[12:14]
        ip, tcp = (frame[26:34], 14 + (frame[14] & 15) * 4) if kind == b"\\x08\\x00" else (frame[22:54], 54)
        proto = frame[23] if kind == b"\\x08\\x00" else frame[20] if kind == b"\\x86\\xdd" else 0
        if s is a and proto == 6 and frame[tcp + 2:tcp + 4] == b"\\x01\\xbb":
            flow, seq = ip + frame[tcp:tcp + 2], int.from_bytes(frame[tcp + 4:tcp + 8], "big")
            if frame[tcp + 13] & 2: said.pop(flow, None); cut.discard(flow); began[flow] = seq + 1
            size = int.from_bytes(frame[16:18], "big") + 14 if kind == b"\\x08\\x00" else len(frame)
            data = frame[tcp + (frame[tcp + 12] >> 4) * 4:size]
            how = open(mode).read()
            if how != "off" and data and flow not in cut and len(said.get(flow, b"")) < 9000 and found(how, flow, seq, data): cut.add(flow)
            if flow in cut: continue
        (b if s is a else a).send(frame)
"""

# Asks the site for its page under a name, or sends it something large.
# With `cut`, the name comes in the second packet of the connection.
ASK = """
import socket, ssl, sys, time
to, name, size, cut = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
context = ssl.create_default_context(); context.check_hostname = False; context.verify_mode = ssl.CERT_NONE
into, out = ssl.MemoryBIO(), ssl.MemoryBIO()
tls = context.wrap_bio(into, out, server_hostname=name)
line = socket.create_connection((to, 443), timeout=3)
line.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
def do(what, *args):
    while True:
        try: return what(*args)
        except ssl.SSLWantReadError: pass
        finally: flush()
        got = line.recv(65536)
        if not got: raise EOFError
        into.write(got)
def flush():
    global cut
    data = out.read()
    if cut and data: line.sendall(data[:cut]); time.sleep(0.02); data, cut = data[cut:], 0
    line.sendall(data)
do(tls.do_handshake)
line.settimeout(20)
do(tls.write, b"%s / HTTP/1.0\\r\\nContent-Length: %d\\r\\n\\r\\n" % (b"POST" if size else b"GET", size))
block = b"x" * 16000
while size: size -= do(tls.write, block[:size])
answer = b""
while True:
    try: got = do(tls.read, 65536)
    except (EOFError, ssl.SSLError): break
    if not got: break
    answer += got
print(answer.split(b"\\r\\n\\r\\n")[-1].decode())
"""


def main():
    rules, base = net.load("check-net-rules"), net.load("checklib")
    check = base.check
    networkd = net.machine()
    work = tempfile.mkdtemp(prefix="beacon-disguise-")
    filter_, pc, site = (rules.Ns() for _ in range(3))

    def wire(a, a_ns, b, b_ns):
        run("ip", "link", "add", a, "type", "veth", "peer", "name", b)
        for dev, ns in ((a, a_ns), (b, b_ns)):
            if ns:
                run("ip", "link", "set", dev, "netns", ns.pid)
            on = ns.run if ns else run
            on("ip", "link", "set", "lo", "up")
            on("ip", "link", "set", dev, "up")
            # Packets as they would be on a cable: whole, and none too large.
            on("ethtool", "-K", dev, "tx", "off", "rx", "off", "tso", "off", "gso", "off", "gro", "off")
    wire("wan0", None, "f0", filter_)
    wire("f1", filter_, "s0", site)
    wire("lan0", None, "l0", pc)
    site.run("ip", "addr", "add", SITE + "/24", "dev", "s0")
    pc.run("ip", "link", "set", "l0", "address", rules.PC_MAC)
    pc.run("ip", "addr", "add", "192.168.1.10/24", "dev", "l0")
    pc.run("ip", "route", "add", "default", "via", "192.168.1.1")
    cert, key, mode = (os.path.join(work, name) for name in ("cert.pem", "key.pem", "mode"))
    ca, ca_key, ask_for, names = (os.path.join(work, name) for name in ("ca.pem", "ca-key.pem", "site.csr", "names"))
    fresh = ("-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes")
    with open(names, "w") as out:
        out.write(f"subjectAltName=DNS:{BLOCKED},DNS:{FREE}\n")
    for step in (("req", "-x509", *fresh, "-days", "2", "-keyout", ca_key, "-out", ca, "-subj", "/CN=Pretend authority"),
                 ("req", *fresh, "-keyout", key, "-out", ask_for, "-subj", f"/CN={BLOCKED}"),
                 ("x509", "-req", "-in", ask_for, "-CA", ca, "-CAkey", ca_key, "-CAcreateserial", "-days", "2", "-extfile", names,
                  "-out", cert)):
        done = run("openssl", *step)
        assert done.returncode == 0, done.stderr
    # The names, for beacond alone: this mount is this script's own.
    with open(os.path.join(work, "hosts"), "w") as hosts:
        hosts.write(f"127.0.0.1 localhost\n{SITE} {BLOCKED} {FREE}\n203.0.113.99 www.away.example\n")
    run("mount", "--bind", os.path.join(work, "hosts"), "/etc/hosts")

    def looks(how):
        with open(mode + ".new", "w") as out:
            out.write(how)
        os.rename(mode + ".new", mode)
    looks("off")
    procs = [filter_.spawn(sys.executable, "-c", FILTER, "blocked", mode), site.spawn(sys.executable, "-c", HTTPS, cert, key)]
    for proc in procs:
        proc.stdout.readline()

    data, log = os.path.join(work, "data"), open(os.path.join(work, "beacond.log"), "w")
    port = base.free_port()

    def start():
        proc = subprocess.Popen([net.BEACOND, "--bind", f"127.0.0.1:{port}", "--web", os.path.join(ROOT, "web"), "--data", data],
                                stderr=log, env={**os.environ, "BEACON_CONFIRM_SECS": "60", "SSL_CERT_FILE": ca})
        until(lambda: "open http" in open(log.name).read())
        return proc

    def ask(name, to=SITE, size=0, cut=0):
        done = pc.run(sys.executable, "-c", ASK, to, name, str(size), str(cut))
        return done.stdout.strip() or None

    beacond = start()
    try:
        _, _, cookie = base.request(port, "POST", "/api/setup", {"password": base.PASSWORD})
        ws = base.Socket(port, cookie.split(";")[0])

        def staged(want=lambda m: True, timeout=60.0):
            return ws.wait(lambda m: m["type"] == "staged" and want(m), timeout)

        def use(change):
            """Changes the draft, applies it and keeps it."""
            ws.send({"type": "discard"})
            config = staged(lambda m: not m["changes"])["draft"]
            change(config)
            ws.send({"type": "set_draft", "config": config})
            staged(lambda m: m["changes"])
            ws.send({"type": "apply"})
            done = ws.wait(lambda m: m["type"] == "error" or m["type"] == "staged" and m["confirm"] is not None, 60)
            assert done and done["type"] == "staged", f"not applied: {done}"
            ws.send({"type": "keep"})
            staged(lambda m: m["confirm"] is None and not m["changes"])

        def count():
            """How many connections beacond says it disguised."""
            # Reads all that has come, and one or two more: the last is new.
            ws.wait(lambda m: False, 6)
            return [m for m in ws.pending if m["type"] == "snapshot"][-1]["disguised"]

        def router(config):
            config["wan"].update(iface="wan0", mode="static", address=HOME + "/24", gateway=SITE)
            config["lan"]["ifaces"] = ["lan0"]
            config["dns"].update(upstream=[SITE], block_ads=False, block_adult=False)
        use(router)
        check("a site loads", until(lambda: ask(BLOCKED), 30) == HOME)
        for how in ("packet", "arrival", "stream"):
            looks(how)
            check(f"the filter that looks at each {how} blocks it, and no other",
                  ask(BLOCKED) is None and ask(FREE) == HOME)

        def find(site):
            """What beacond says works for a site, and the draft it left."""
            ws.pending.clear()
            ws.send({"type": "find_disguise", "site": site})
            said = ws.wait(lambda m: m["type"] in ("notice", "error"), 60)
            changed = staged(lambda m: m["changes"], 0.2) if said and said["type"] == "notice" else None
            left = changed["draft"]["disguise"] if changed else None
            if left:
                ws.send({"type": "discard"})
                staged(lambda m: not m["changes"])
            return said and said["text"], left

        for how, method in (("packet", "split"), ("arrival", "reorder"), ("stream", "decoy")):
            looks(how)
            said, left = find(f"https://{BLOCKED}/page")
            check(f"it finds that {method} gets past {how}", left and left["enabled"] and left["method"] == method, said)
        said, left = find(FREE)
        check("and that a free site needs nothing", left is None and "without any bypass" in said, said)
        said, left = find("www.away.example")
        check("a site that is not there is told apart", left is None and "Nothing here" in said, said)
        check("nothing of the search stays behind", "beacon_try" not in run("nft", "list", "tables").stdout)

        def with_(**settings):
            use(lambda config: config["disguise"].update(enabled=True, **settings))
        passes = {"split": ("packet",), "reorder": ("packet", "arrival"), "decoy": ("packet", "arrival", "stream")}
        for method, beaten in passes.items():
            with_(method=method)
            for how in ("packet", "arrival", "stream"):
                looks(how)
                got = ask(BLOCKED)
                check(f"{method}: {'gets past' if how in beaten else 'is not enough for'} {how}", (got == HOME) == (how in beaten), got)
            looks("packet")
            check(f"{method}: a name in the second packet is found too", ask(BLOCKED, cut=60) == HOME)
            looks("off")
            check(f"{method}: a large upload arrives whole", ask(BLOCKED, size=BIG) == str(BIG))

        # IPv6, which is routed and not translated. The addresses are given
        # by hand, as the provider here hands none out.
        for on, addr, dev in ((run, ROUTER6, "br-lan"), (run, HOME6, "wan0"), (site.run, SITE6, "s0"), (pc.run, PC6, "l0")):
            on("ip", "-6", "addr", "add", addr + "/64", "dev", dev, "nodad")
        pc.run("ip", "-6", "route", "add", "default", "via", ROUTER6)
        site.run("ip", "-6", "route", "add", "2001:db8:2::/64", "via", HOME6)
        check("IPv6: the site loads", until(lambda: ask(FREE, SITE6)) == PC6)
        looks("stream")
        check("IPv6: and gets past the filter", ask(BLOCKED, SITE6) == PC6)

        before = count()
        with_(sites=["free.example"])
        got, after = ask(BLOCKED), count()
        check("a site that is not on the list is left alone", got is None and after == before, (got, before, after))
        got, after = ask(FREE), count()
        check("one that is on it is not", got == HOME and after == before + 1, (got, before, after))
        with_(sites=["blocked.example"])
        check("putting the blocked site on the list gets past the filter", ask(BLOCKED) == HOME)

        quic = "import socket\ns=socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.settimeout(1); s.connect(('%s', 443))\n" \
               "s.send(b'x')\ntry: s.recv(1)\nexcept ConnectionRefusedError: print('refused')\nexcept OSError: print('silence')" % SITE
        refused = pc.py(quic).stdout.strip()
        check("QUIC is refused at once", refused == "refused", refused)

        mac = rules.PC_MAC
        sent = base.uploads(rules.NFT).get(mac, 0)
        got = ask(BLOCKED, size=BIG)
        more = base.uploads(rules.NFT).get(mac, 0) - sent
        check("uploads are counted for the device", got == str(BIG) and more > BIG, (got, more))

        beacond.kill()
        beacond.wait()
        got = ask(FREE), ask(BLOCKED)
        check("with beacond gone, sites still load as they would without it", got == (HOME, None), got)
        beacond = start()
        check("started again, it gets past the filter again", until(lambda: ask(BLOCKED) == HOME, 40))

        ws = base.Socket(port, cookie.split(";")[0])
        use(lambda config: config["devices"].append({"mac": mac, "blocked": True, "bed_from": "23:00", "bed_to": "07:00"}))
        check("a blocked device stays blocked", ask(FREE) is None and ask(BLOCKED) is None)
        use(lambda config: (config["devices"].clear(), config["disguise"].update(enabled=False)))
        check("switched off, everything is as before", ask(FREE) == HOME and ask(BLOCKED) is None and count() is None
              and "queue" not in run("nft", "list", "table", "inet", "beacon").stdout)
    finally:
        for proc in (beacond, networkd, *procs, *(ns.proc for ns in (filter_, pc, site))):
            proc.kill()
        if base.failed:
            print("--- beacond output ---")
            print(open(log.name).read()[-3000:])
        shutil.rmtree(work, ignore_errors=True)
    print(f"\n{'FAILED' if base.failed else 'all ok'}")
    sys.exit(1 if base.failed else 0)


if __name__ == "__main__":
    if os.geteuid() != 0:
        sys.exit("check-disguise: run it as root; it works in namespaces of its own")
    tools = ("nft", "dnsmasq", "ip", "unshare", "nsenter", "dbus-daemon", "networkctl", "openssl", "ethtool")
    missing = [tool for tool in tools if not shutil.which(tool)]
    if missing or not os.path.exists(net.NETWORKD):
        sys.exit(f"check-disguise: not installed: {', '.join(missing) or 'systemd-networkd'}")
    if not os.path.exists(net.BEACOND):
        sys.exit(f"{net.BEACOND} is missing; run cargo build -p beacond")
    if os.environ.get("BEACON_IN_NS") != "1":
        os.environ["BEACON_IN_NS"] = "1"
        os.execvp("unshare", ["unshare", "--net", "--mount", "--pid", "--fork", "--kill-child", "--mount-proc",
                              sys.executable, os.path.abspath(__file__)])
    main()
