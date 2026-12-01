"""What the check scripts share: a WebSocket client, an HTTP helper, a free
port, a small server the browser probe reports to, and readers for the
counters Beacon's rules keep."""
import base64, http.client, http.server, json, os, socket, struct, subprocess, sys, threading, time

PASSWORD = "correct horse battery"
failed = 0


def check(name, ok, detail=""):
    global failed
    failed += not ok
    print(("ok    " if ok else "FAIL  ") + name + (f"  [{detail}]" if detail else ""))


class Socket:
    """Just enough WebSocket to talk JSON text frames to hearthd."""

    def __init__(self, port, cookie, path="/ws", origin=None):
        self.sock = socket.create_connection(("127.0.0.1", port))
        key = base64.b64encode(os.urandom(16)).decode()
        lines = [f"GET {path} HTTP/1.1", f"Host: 127.0.0.1:{port}", "Upgrade: websocket",
                 "Connection: Upgrade", f"Sec-WebSocket-Key: {key}", "Sec-WebSocket-Version: 13"]
        if cookie:
            lines.append(f"Cookie: {cookie}")
        if origin:
            lines.append(f"Origin: {origin}")
        self.sock.sendall(("\r\n".join(lines) + "\r\n\r\n").encode())
        head = b""
        while b"\r\n\r\n" not in head:
            chunk = self.sock.recv(1)
            if not chunk:
                break
            head += chunk
        self.status = int(head.split(b" ")[1]) if head else 0
        self.buffer = b""
        self.pending = []

    def _read(self, count):
        while len(self.buffer) < count:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise ConnectionError("socket closed")
            self.buffer += chunk
        out, self.buffer = self.buffer[:count], self.buffer[count:]
        return out

    def _frame(self):
        first, second = self._read(2)
        length = second & 0x7F
        if length == 126:
            length = struct.unpack(">H", self._read(2))[0]
        elif length == 127:
            length = struct.unpack(">Q", self._read(8))[0]
        return first & 0x0F, self._read(length)

    def send(self, message):
        self._send_frame(0x1, json.dumps(message).encode())

    def send_bytes(self, data):
        self._send_frame(0x2, data)

    def _send_frame(self, opcode, payload):
        mask = os.urandom(4)
        head = bytes([0x80 | opcode])
        if len(payload) < 126:
            head += bytes([0x80 | len(payload)])
        elif len(payload) < 65536:
            head += bytes([0x80 | 126]) + struct.pack(">H", len(payload))
        else:
            head += bytes([0x80 | 127]) + struct.pack(">Q", len(payload))
        self.sock.sendall(head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))

    def raw(self, timeout=5.0):
        """The next frame as (opcode, bytes), or None on timeout."""
        self.sock.settimeout(timeout)
        try:
            return self._frame()
        except (socket.timeout, TimeoutError):
            return None

    def wait(self, want, timeout=10.0):
        """The first message for which `want(message)` is true."""
        for i, message in enumerate(self.pending):
            if want(message):
                return self.pending.pop(i)
        deadline = time.time() + timeout
        while time.time() < deadline:
            frame = self.raw(max(0.05, deadline - time.time()))
            if frame is None:
                break
            if frame[0] == 0x1:
                message = json.loads(frame[1])
                if want(message):
                    return message
                self.pending.append(message)
        return None

    def of(self, kind, timeout=10.0):
        return self.wait(lambda m: m["type"] == kind, timeout)

    def apps(self, want, timeout=12.0):
        """The app list of the first snapshot for which `want(apps by id)` is true."""
        self.pending = [m for m in self.pending if m["type"] != "snapshot"]
        found = self.wait(lambda m: m["type"] == "snapshot" and want({a["id"]: a for a in m["apps"]}), timeout)
        return {a["id"]: a for a in found["apps"]} if found else None

    def job(self, title_part, timeout=25.0):
        """Waits for a job to end; returns (state, lines)."""
        lines = []

        def ended(m):
            if m["type"] == "job" and title_part in m["title"]:
                if m.get("line"):
                    lines.append(m["line"])
                return m["state"] != "running"
            return False

        done = self.wait(ended, timeout)
        # The server frees the app a moment after announcing the end.
        time.sleep(0.2)
        return (done["state"] if done else "timeout"), lines


def request(port, method, path, body=None, cookie=None, headers=None):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    send = dict(headers or {})
    if cookie:
        send["Cookie"] = cookie
    data = None
    if isinstance(body, (bytes, bytearray)):
        data = body
    elif body is not None:
        data = json.dumps(body).encode()
        send["Content-Type"] = "application/json"
    conn.request(method, path, body=data, headers=send)
    response = conn.getresponse()
    raw = response.read()
    try:
        parsed = json.loads(raw)
    except ValueError:
        parsed = raw
    return response.status, parsed, response.getheader("Set-Cookie")


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def nft_json(nft, *args):
    done = subprocess.run([nft, "-j", *args], capture_output=True, text=True, check=True)
    return json.loads(done.stdout)["nftables"]


def counted(nft, family, table, name):
    """Bytes per element of a counting set, as beacond reads them."""
    return {e["elem"]["val"]: e["elem"]["counter"]["bytes"]
            for item in nft_json(nft, "list", "set", family, table, name) for e in item.get("set", {}).get("elem", [])}


def downloads(nft):
    """Each device's downloads, by hardware address."""
    return counted(nft, "bridge", "beacon_meter", "acct_down")


def uploads(nft):
    """Each device's uploads, by hardware address."""
    return counted(nft, "inet", "beacon", "acct_up")


def counters(nft):
    """The named counters of the main table, by name."""
    return {item["counter"]["name"]: item["counter"]
            for item in nft_json(nft, "list", "counters", "table", "inet", "beacon") if "counter" in item}



class Reports(http.server.BaseHTTPRequestHandler):
    results = []
    done = threading.Event()

    def log_message(self, *args):
        pass

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        if self.path == "/report":
            Reports.results.append(json.loads(body))
        elif self.path == "/done":
            Reports.done.set()
        self.send_response(204)
        self.end_headers()

    def do_GET(self):
        # The page's load event waits on this image, and Firefox takes its
        # screenshot at load, so holding it open times the screenshot.
        Reports.done.wait(timeout=170)
        time.sleep(0.2)
        self.send_response(200)
        self.send_header("Content-Type", "image/gif")
        self.end_headers()
        self.wfile.write(b"GIF89a\x01\x00\x01\x00\x00\x00\x00;")


