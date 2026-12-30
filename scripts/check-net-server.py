#!/usr/bin/env python3
"""Talk to `beacond --demo` the way the page does and check what it answers.

Usage, from the project root, after `cargo build -p beacond` and
`sh scripts/build-web.sh`:

    python3 scripts/check-net-server.py [--beacond PATH]

Covers login, the draft, apply with its countdown, keep, the automatic
undo, the data budget and the provider's figure, the demo's stand-in for
a login to the provider, what survives a restart, that the VPN key never
leaves the server, and looking for a new version among pretend releases. Needs only python3.
"""

import argparse
import hashlib
import http.server
import importlib.util
import json
import os
import platform
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# The WebSocket client and HTTP helper live in checklib.py.
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import checklib as base  # noqa: E402
Socket, request, free_port, check, PASSWORD = base.Socket, base.request, base.free_port, base.check, base.PASSWORD

TV = "a8:23:fe:91:0c:5e"
GB = 1 << 30
# A made-up login: the demo never contacts the provider.
LOGIN = {"kind": "we", "number": "0223456789", "password": "not-a-real-secret"}


def staged(ws, want=lambda s: True, timeout=10.0):
    """The first draft report for which `want` is true."""
    return ws.wait(lambda m: m["type"] == "staged" and want(m), timeout)


def set_draft(ws, config):
    ws.send({"type": "set_draft", "config": config})


def budget(ws, want, timeout=10.0):
    """The data budget of the first snapshot for which `want` is true."""
    snap = ws.wait(lambda m: m["type"] == "snapshot" and m["budget"] and want(m["budget"]), timeout)
    return snap and snap["budget"]


def run(port, data):
    check("the socket refuses anyone not logged in", Socket(port, None).status == 401)
    status, _, set_cookie = request(port, "POST", "/api/setup", {"password": PASSWORD})
    cookie = (set_cookie or "").split(";")[0]
    check("first run sets the password and logs in", status == 200 and cookie.startswith("beacon_session="), cookie[:20])
    check("a page from another site cannot open the socket", Socket(port, cookie, origin="http://evil.example").status == 403)
    hearth = cookie.replace("beacon_session=", "hearth_session=")
    check("a Hearth session is not a Beacon session", Socket(port, hearth).status == 401)
    ws = Socket(port, cookie)
    check("the socket opens with a session", ws.status == 101, ws.status)

    hello = ws.of("hello")
    check("hello says this is the demo and lists the programs", hello and hello["demo"] and hello["version"] == 11
          and {t["name"] for t in hello["tools"]} >= {"nft", "dnsmasq", "hostapd"}, hello)
    snap = ws.wait(lambda m: m["type"] == "snapshot" and len(m["devices"]) >= 9, 12)
    check("the snapshot lists the network's devices", snap is not None)
    names = {d["hostname"]: d for d in snap["devices"]} if snap else {}
    check("devices carry maker, kind and medium", names.get("lgwebostv", {}).get("vendor") == "LG Electronics"
          and names["lgwebostv"]["kind"] == "tv" and names["lgwebostv"]["medium"] == "wifi5", names.get("lgwebostv"))
    snap = ws.wait(lambda m: m["type"] == "snapshot" and m["internet"]["down"] > 0 and m["internet"]["latency_ms"], 15)
    check("traffic and latency are measured", snap is not None)
    check("interfaces have their roles", snap and {l["name"]: l["role"] for l in snap["links"]}.get("enp1s0") == "internet")

    # ---- The data budget ----------------------------------------------------
    tv = next((d for d in snap["devices"] if d["mac"] == TV), {}) if snap else {}
    check("each device's use today and this period is counted both ways",
          tv.get("today", {}).get("down", 0) > 0 and tv.get("period", {}).get("down", 0) >= tv["today"]["down"]
          and tv["period"]["up"] > 0, tv)
    status = snap and snap["budget"]
    check("the budget counts the line over the period, without a figure from the provider",
          status and status["allowance"] == 250 * GB and status["used"] == snap["internet"]["period_down"]
          + snap["internet"]["period_up"] and status["renews"] > status["period_start"] and status["reading"] is None,
          status)
    ws.send({"type": "set_reading", "reading": {"remaining": 200 * GB, "total": 300 * GB, "renews_on": "", "taken_at": 0}})
    check("the provider's figure is taken", "in use" in (ws.of("notice") or {}).get("text", ""))
    status = budget(ws, lambda b: b["reading"])
    check("and the budget follows it from then on", status and status["allowance"] == 300 * GB
          and 0 <= status["used"] - 100 * GB < GB and status["reading"]["taken_at"] > 0, status)
    for reading, why in [({"remaining": 301 * GB, "total": 300 * GB}, "cannot be more"),
                         ({"remaining": 0, "total": 1 << 63}, "not a limit"),
                         ({"remaining": 1, "total": 2, "taken_at": int(time.time()) - 7200}, "more than an hour old")]:
        ws.send({"type": "set_reading", "reading": reading})
        error = ws.of("error")
        check(f"a figure that cannot be used is refused with the reason: {why}", error and why in error["text"], error)
        staged(ws)
    ws.pending = [m for m in ws.pending if m["type"] != "snapshot"]
    status = budget(ws, lambda b: True)
    check("and the figure in use stays", status and status["allowance"] == 300 * GB, status)
    reading = {"remaining": 50 * GB, "total": 150 * GB, "renews_on": "", "taken_at": int(time.time()) - 600}
    path = os.path.join(data, "demo", "quota-reading.json")

    def leave(reading):
        with open(path + ".new", "w") as f:
            json.dump(reading, f)
        os.replace(path + ".new", path)

    leave({**reading, "taken_at": int(time.time()) - 7200})
    event = ws.wait(lambda m: m["type"] == "event" and "quota-reading.json was not used yet" in m["text"], 6)
    check("a figure left in the data folder that is too old says why, and waits", event is not None and "hour old" in event["text"], event)
    leave(reading)
    status = budget(ws, lambda b: b["allowance"] == 150 * GB)
    check("one figure is nothing to compare with", status and status["compared"] is None, status)
    check("a figure left in the data folder is picked up", status and status["reading"] == reading, status)
    said = [m["text"] for m in ws.pending if m["type"] == "event" and "figure is in use" in m["text"]]
    check("only the figure given by hand is news", len(said) == 1 and "300.0 GB" in said[0], said)

    # ---- Beacon's own login to the provider ------------------------------------
    config = staged(ws)["draft"]
    set_draft(ws, {**config, "budget": {**config["budget"], "provider": {**LOGIN, "number": "12345"}}})
    error = ws.of("error")
    check("a WE login needs a landline number", error and "landline" in error["text"], error)
    staged(ws)
    config["budget"]["provider"] = LOGIN
    set_draft(ws, config)
    now = staged(ws, lambda s: s["changes"])
    check("the login is described without its password", now and now["changes"] == [
        "Login to the provider's account: none to WE", "Number of the provider's account: none to 0223456789",
        "Password of the provider's account changed"], now and now["changes"])
    ws.send({"type": "apply"})
    staged(ws, lambda s: s["confirm"] is not None)
    ws.send({"type": "keep"})
    staged(ws, lambda s: s["confirm"] is None)
    status = budget(ws, lambda b: b["login"] and b["login"]["fetched_at"], 20)
    login = status and status["login"]
    check("the demo simulates the provider's figure after a login changes", status and status["reading"]
          and status["reading"]["total"] == 250 * GB and status["reading"]["remaining"] == 181 * GB + GB // 4
          and login["problem"] == "" and login["next_at"] == login["attempted_at"] + 6 * 3600, status)
    ws.send({"type": "fetch_reading"})
    error = ws.of("error")
    check("fetching again within 15 minutes is refused, saying when", error and "try again in 15 minutes" in error["text"], error)

    first = staged(ws)
    config = first["draft"]
    check("nothing waits at the start", first["changes"] == [] and first["confirm"] is None and first["applied"] == config)
    check("the VPN's private key is never sent", config["vpn"]["private_key"] == "" and len(config["vpn"]["public_key"]) == 44)

    # ---- The draft ---------------------------------------------------------
    bad = json.loads(json.dumps(config))
    bad["wan"]["mtu"] = 12
    set_draft(ws, bad)
    error = ws.of("error")
    check("an invalid draft is refused with the reason", error and "576" in error["text"], error)
    check("and the draft is unchanged", staged(ws)["draft"]["wan"]["mtu"] == 1500)

    evil = json.loads(json.dumps(config))
    evil["lan"]["domain"] = "lan\nserver=6.6.6.6"
    set_draft(ws, evil)
    check("text that would break out of a settings file is refused", ws.of("error") is not None)
    staged(ws)

    config["devices"].append({"mac": TV, "blocked": True, "fixed_ip": "192.168.1.42",
                              "bed_from": "23:00", "bed_to": "07:00"})
    config["devices"] = [d for i, d in enumerate(config["devices"]) if d["mac"] != TV or i == len(config["devices"]) - 1]
    set_draft(ws, config)
    now = staged(ws, lambda s: s["changes"])
    check("a change is described in words, by device name", now and now["changes"] == ["lgwebostv: internet blocked"], now and now["changes"])
    check("the applied settings are untouched", now["applied"]["devices"] != now["draft"]["devices"])

    ws.send({"type": "keep"})
    check("there is nothing to keep before an apply", "nothing waiting" in (ws.of("error") or {}).get("text", ""))
    staged(ws)

    # ---- Apply, and the undo ------------------------------------------------
    ws.send({"type": "apply"})
    applied = staged(ws, lambda s: s["confirm"] is not None)
    check("apply starts the countdown", applied and 0 < applied["confirm"] <= 3 and applied["changes"] == [], applied and applied["confirm"])
    ws.send({"type": "apply"})
    check("a second apply must wait", "still waiting" in (ws.of("error") or {}).get("text", ""))
    staged(ws)
    undone = staged(ws, lambda s: s["confirm"] is None, 8)
    check("without Keep the earlier settings come back", undone and undone["changes"] == ["lgwebostv: internet blocked"], undone)
    event = ws.wait(lambda m: m["type"] == "event" and "Nobody pressed Keep" in m["text"], 3)
    check("and the activity says why", event is not None)

    ws.send({"type": "apply"})
    staged(ws, lambda s: s["confirm"] is not None)
    ws.send({"type": "keep"})
    kept = staged(ws, lambda s: s["confirm"] is None)
    check("keep makes it permanent", kept and kept["changes"] == [] and kept["applied"]["devices"][0]["blocked"], kept)
    quiet = ws.wait(lambda m: m["type"] == "staged" and m["changes"], 4)
    check("and no undo follows", quiet is None, quiet)
    blocked = ws.wait(lambda m: m["type"] == "snapshot" and any(d["mac"] == TV and d["down"] == 0 for d in m["devices"]), 10)
    check("the blocked device's traffic stops", blocked is not None)

    ws.send({"type": "revisions"})
    revisions = ws.of("revisions")
    check("the kept change is an earlier version", revisions and revisions["list"][0]["note"] == "lgwebostv: internet blocked", revisions)

    # ---- The remote server ---------------------------------------------------
    ws.send({"type": "tunnel_link", "link": "trojan://remote-s3cret@198.51.100.9:443?sni=shop.example.net#Oslo"})
    linked = staged(ws, lambda s: s["changes"])
    check("a link fills in the remote server, switched off", linked and linked["draft"]["tunnel"]["host"] == "198.51.100.9"
          and linked["draft"]["tunnel"]["sni"] == "shop.example.net", linked and linked["draft"]["tunnel"])
    ws.send({"type": "tunnel_link", "link": "trojan://x@evil\nserver=6.6.6.6:443"})
    check("a link that would break out of a settings file is refused", ws.of("error") is not None)
    staged(ws)
    ws.of("notice")
    ws.send({"type": "test_tunnel"})
    said = ws.wait(lambda m: m["type"] == "notice" and "Oslo" in m["text"], 12)
    check("the remote server can be tested", said is not None)
    ws.send({"type": "discard"})
    staged(ws, lambda s: not s["changes"])

    # ---- Devices -------------------------------------------------------------
    ws.send({"type": "rename_device", "mac": TV, "name": "Living-room TV"})
    renamed = ws.wait(lambda m: m["type"] == "snapshot" and any(d["name"] == "Living-room TV" and d["named"] for d in m["devices"]), 6)
    check("a device can be named, at once", renamed is not None)
    ws.send({"type": "forget_device", "mac": TV})
    check("an online device cannot be forgotten", "away" in (ws.of("error") or {}).get("text", ""))
    staged(ws)
    ws.send({"type": "wake", "mac": TV})
    check("a wake-up call is acknowledged", "Living-room TV" in (ws.of("notice") or {}).get("text", ""))

    # ---- VPN, files, diagnostics --------------------------------------------
    ws.send({"type": "add_peer", "name": "Tablet"})
    peer = ws.of("peer_added")
    check("adding a VPN device returns its file and a QR code", peer and "[Interface]" in peer["config"]
          and "Endpoint = myhome.example.org:51820" in peer["config"] and "<svg" in peer["qr_svg"], peer and peer["config"])
    draft = staged(ws, lambda s: s["changes"])
    check("the device is in the draft with an address of its own", draft and draft["changes"] == ["VPN device added: Tablet"]
          and draft["draft"]["vpn"]["peers"][-1]["address"] == "10.8.0.4", draft and draft["changes"])
    client_key = peer["config"].split("PrivateKey = ")[1].split("\n")[0]
    check("the device's key is stored nowhere", client_key not in json.dumps(draft))

    for kind, marker in [("nftables", "table inet beacon"), ("dnsmasq", "dhcp-range=set:home"),
                         ("hostapd", "ssid=Home"), ("networkd", "10-beacon-wan.network"), ("wireguard", "PrivateKey=(hidden)")]:
        ws.send({"type": "show_file", "kind": kind, "draft": True})
        shown = ws.of("file")
        check(f"the {kind} file can be read", shown and marker in shown["text"], shown and shown["text"][:80])
    ws.send({"type": "show_file", "kind": "nftables", "draft": True})
    check("the draft's firewall blocks the device", TV in ws.of("file")["text"])
    ws.send({"type": "show_file", "kind": "export", "draft": False})
    export = ws.of("file")
    check("the export is the whole configuration, key included", export and len(json.loads(export["text"])["vpn"]["private_key"]) == 44)

    ws.send({"type": "diagnose", "probe": "ping", "target": "1.1.1.1; reboot"})
    check("a diagnostic target must be a name or an address", ws.of("error") is not None)
    staged(ws)
    ws.send({"type": "diagnose", "probe": "ping", "target": "example.com"})
    done = ws.wait(lambda m: m["type"] == "job" and m["state"] == "done", 10)
    check("a ping runs as a job", done and done["title"] == "Ping example.com", done)

    ws.send({"type": "lookups"})
    lookups = ws.of("lookups")
    check("recent lookups are listed, some blocked", lookups and any(l["blocked"] for l in lookups["list"])
          and any(not l["blocked"] for l in lookups["list"]), lookups and lookups["list"][:3])
    ws.send({"type": "history", "range": "hour"})
    check("history answers", ws.of("history") is not None)

    ws.send({"type": "import", "json": export["text"]})
    back = staged(ws, lambda s: s["changes"] == [])
    check("loading the export makes it the draft", back is not None)
    ws.send({"type": "import", "json": "{not json"})
    check("something that is not settings is refused", "not Beacon settings" in (ws.of("error") or {}).get("text", ""))
    staged(ws)

    # ---- When the data budget runs low ---------------------------------------
    ws.send({"type": "set_reading", "reading": {"remaining": 0, "total": GB}})
    status = budget(ws, lambda b: b["state"] == "spent")
    check("a spent allowance only warns by default", status and not status["holding"], status)
    config = staged(ws)["draft"]
    config["budget"].update(action="block", everyone=True)
    set_draft(ws, config)
    error = ws.of("error")
    check("blocking every device is refused", error and "never for every device" in error["text"], error)
    staged(ws)
    config["budget"].update(action="slow", everyone=True, slow_mbit=2)
    set_draft(ws, config)
    staged(ws, lambda s: s["changes"])
    ws.send({"type": "apply"})
    ws.pending = [m for m in ws.pending if m["type"] != "snapshot"]
    slowed = lambda m: m["type"] == "snapshot" and m["budget"]["holding"] and all(
        d["held"] == "slowed" for d in m["devices"] if d["online"] and d["mac"] != TV)
    snap = ws.wait(slowed, 8)
    check("an applied setting that trips the budget slows every device", snap is not None)
    snap = ws.wait(lambda m: m["type"] == "snapshot" and not m["budget"]["holding"]
                   and all(d["held"] == "none" for d in m["devices"]), 12)
    check("going back from it lifts every hold", snap is not None)
    event = ws.wait(lambda m: m["type"] == "event" and "no longer holds" in m["text"], 4)
    check("and the activity says so", event is not None)
    ws.send({"type": "apply"})
    staged(ws, lambda s: s["confirm"] is not None)
    ws.send({"type": "keep"})
    staged(ws, lambda s: s["confirm"] is None)
    check("kept, it holds", ws.wait(slowed, 8) is not None)
    ws.send({"type": "release_budget"})
    check("full speed until midnight is acknowledged",
          ws.wait(lambda m: m["type"] == "notice" and "midnight" in m["text"], 6) is not None)
    ws.pending = [m for m in ws.pending if m["type"] != "snapshot"]
    status = budget(ws, lambda b: b["released"] and not b["holding"])
    check("and lifts the holds", status is not None, status)
    ws.pending = [m for m in ws.pending if m["type"] != "snapshot"]
    return cookie, ws.wait(lambda m: m["type"] == "snapshot", 4)


def after_restart(port, cookie, before, saved):
    ws = Socket(port, cookie)
    check("the session survives a restart", ws.status == 101, ws.status)
    now = staged(ws)
    check("kept settings survive a restart", now and any(d["mac"] == TV and d["blocked"] for d in now["applied"]["devices"]))
    snap = ws.wait(lambda m: m["type"] == "snapshot" and any(d["name"] == "Living-room TV" for d in m["devices"]), 8)
    check("device names survive a restart", snap is not None)
    ws.send({"type": "revisions"})
    check("earlier versions survive a restart", len(ws.of("revisions")["list"]) == 3)
    snap = ws.wait(lambda m: m["type"] == "snapshot" and m["budget"], 8)
    was = {a["key"]: a["since"] for a in before["alerts"]}
    check("what was a problem before a restart is not a new one after it", was and all(
        a["since"] == was[a["key"]] for a in snap["alerts"] if a["key"] in was) and was.keys() <= {a["key"] for a in snap["alerts"]},
          snap and (was, snap["alerts"]))
    # What was counted since the last save, at most half a minute, is lost;
    # what was saved comes back.
    check("the period's use and the provider's figure survive a restart",
          snap and snap["budget"]["reading"] == before["budget"]["reading"]
          and 0 < saved <= snap["internet"]["period_down"], snap and (saved, snap["internet"]["period_down"]))
    # Past the first try's short wait after a start: a restart does not log in again so soon.
    time.sleep(8)
    ws.pending = [m for m in ws.pending if m["type"] != "snapshot"]
    snap = ws.wait(lambda m: m["type"] == "snapshot" and m["budget"] and m["budget"]["login"], 8)
    check("a restart does not log in to the provider again within 15 minutes",
          snap and snap["budget"]["login"]["attempted_at"] == before["budget"]["login"]["attempted_at"] > 0,
          snap and snap["budget"]["login"])
    hello = ws.of("hello")
    joined = [e["text"] for e in hello["events"] if "joined the network" in e["text"]] if hello else []
    check("a device that joined before a restart does not join again", len(joined) == len(set(joined)), joined)
    check("the provider's password is in no event", hello and LOGIN["password"] not in json.dumps(hello["events"]))
    status, _, _ = request(port, "POST", "/api/logout", {}, cookie)
    check("logging out is acknowledged", status == 200, status)
    ws.send({"type": "revisions"})
    answered, closed = False, False
    deadline = time.time() + 8
    while time.time() < deadline and not closed:
        try:
            frame = ws.raw(max(0.05, deadline - time.time()))
        except (ConnectionError, OSError):
            closed = True
            break
        if frame is None:
            break
        if frame[0] == 0x8:
            closed = True
        elif frame[0] == 0x1 and json.loads(frame[1])["type"] == "revisions":
            answered = True
    check("a socket open before the logout runs no more commands and closes", closed and not answered,
          (closed, answered))


class Releases(http.server.BaseHTTPRequestHandler):
    """Pretend GitHub: `files` by path, and what was asked for."""
    files, asked = {}, []

    def do_GET(self):
        self.asked.append(self.path)
        body = self.files.get(self.path)
        self.send_response(404 if body is None else 200)
        self.end_headers()
        self.wfile.write(body or b"")

    def log_message(self, *_):
        pass


def updates(command, env, port):
    """Beacon looks for a new version when asked, and keeps only one whose
    checksum matches."""
    github = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Releases)
    threading.Thread(target=github.serve_forever, daemon=True).start()
    base_url = f"http://127.0.0.1:{github.server_port}"
    asset = f"beacon-linux-{'arm64' if platform.machine() in ('aarch64', 'arm64') else 'amd64'}.tar.gz"
    tarball = b"not really a tarball"

    def publish(*releases):
        """Each is (tag, prerelease, whether its checksum is right)."""
        listed = []
        for tag, pre, good in releases:
            for name, body in ((asset, tarball), (f"{asset}.sha256", hashlib.sha256(tarball if good else b"").hexdigest().encode())):
                Releases.files[f"/{tag}/{name}"] = body
            listed.append({"tag_name": tag, "draft": False, "prerelease": pre, "assets": [
                {"name": n, "browser_download_url": f"{base_url}/{tag}/{n}"} for n in (asset, f"{asset}.sha256")]})
        Releases.files["/releases"] = json.dumps(listed).encode()

    server = subprocess.Popen(command, env={**env, "BEACON_RELEASES_URL": f"{base_url}/releases"}, stderr=subprocess.DEVNULL)
    kept = os.path.join(command[command.index("--data") + 1], "demo", "update", "beacon.tar.gz")
    try:
        listening(port)
        _, _, cookie = request(port, "POST", "/api/setup", {"password": PASSWORD})
        ws = Socket(port, cookie.split(";")[0])
        hello = ws.of("hello")
        ws.send({"type": "release"})
        first = ws.of("release")
        check("Beacon says its version, and asks nobody about others by itself", first and first["current"] == hello["beacon"]
              and first["latest"] is None and not first["ready"] and Releases.asked == [], first)

        def look():
            ws.send({"type": "check_release"})
            return ws.wait(lambda m: m["type"] == "release" and "Looking for" not in m["text"], 20)

        publish((f"v{hello['beacon']}", False, True), ("v99.0.0", True, True))
        found = look()
        check("a pre-release is not offered", found and found["latest"] is None and "newest" in found["text"], found)
        publish(("v98.0.0", False, False))
        found = look()
        check("a download that does not match its checksum is thrown away", found and found["latest"] == "98.0.0"
              and not found["ready"] and "does not match" in found["text"] and not os.path.exists(kept), found)
        publish(("v98.0.0", False, True), ("v97.0.0", False, True))
        found = look()
        check("the newest version is downloaded once its checksum matches", found and found["latest"] == "98.0.0"
              and found["ready"] and open(kept, "rb").read() == tarball, found)
        Releases.asked.clear()
        look()
        check("and not downloaded again", f"/v98.0.0/{asset}" not in Releases.asked, Releases.asked)
        ws.send({"type": "install_release"})
        error = ws.of("error")
        check("a Beacon the installer did not set up does not replace itself", error and "not set up by the installer" in error["text"], error)
        Releases.files.clear()
        found = look()
        check("a check that fails says so and keeps what was found", found and "Could not look" in found["text"]
              and found["latest"] == "98.0.0" and found["ready"], found)
    finally:
        server.terminate()
        server.wait()
        github.shutdown()


def listening(port, seconds=20):
    """Waits for beacond to take connections: a busy machine starts it slowly."""
    deadline = time.time() + seconds
    while time.time() < deadline:
        try:
            socket.create_connection(("127.0.0.1", port), timeout=1).close()
            return
        except OSError:
            time.sleep(0.1)


def saved_line(db):
    """The line's downloads as the database has them, this period and before."""
    with sqlite3.connect(db) as conn:
        return conn.execute("SELECT COALESCE(SUM(down), 0) FROM usage WHERE who = 'line'").fetchone()[0]


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    target = os.environ.get("CARGO_TARGET_DIR", os.path.join(ROOT, "target"))
    parser.add_argument("--beacond", default=os.path.join(target, "debug", "beacond"))
    args = parser.parse_args()
    if not os.path.exists(args.beacond):
        sys.exit(f"check-net-server: {args.beacond} is missing; run cargo build -p beacond")
    if not os.path.exists(os.path.join(ROOT, "web", "index.html")):
        sys.exit("check-net-server: web/ is missing")

    port = free_port()
    with tempfile.TemporaryDirectory() as tmp:
        command = [args.beacond, "--demo", "--bind", f"127.0.0.1:{port}", "--web", os.path.join(ROOT, "web"),
                   "--data", os.path.join(tmp, "data")]
        env = {**os.environ, "BEACON_CONFIRM_SECS": "3"}
        log = open(os.path.join(tmp, "beacond.log"), "w")
        server = subprocess.Popen(command, stderr=log, env=env)
        try:
            listening(port)
            cookie, before = run(port, os.path.join(tmp, "data"))
            # Use is saved every half minute: wait for a save to restart after.
            db = os.path.join(tmp, "data", "demo", "beacon.db")
            deadline = time.time() + 40
            while saved_line(db) == 0 and time.time() < deadline:
                time.sleep(1)
            saved = saved_line(db)
            server.terminate()
            server.wait()
            server = subprocess.Popen(command, stderr=log, env=env)
            listening(port)
            after_restart(port, cookie, before, saved)
            server.terminate()
            server.wait()
            updates([*command[:-1], os.path.join(tmp, "updates")], env, port)
        finally:
            server.terminate()
            server.wait()
            log.close()
            if base.failed:
                print("--- beacond output ---")
                print(open(os.path.join(tmp, "beacond.log")).read()[-3000:])
    print(f"\n{'FAILED' if base.failed else 'all ok'}")
    sys.exit(1 if base.failed else 0)


if __name__ == "__main__":
    main()
