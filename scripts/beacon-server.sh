#!/bin/sh
# Sets up the other end of Beacon's "Remote server" on a Linux server with
# systemd, as root, and prints a link to paste into Beacon:
#
#   curl -fsSL https://raw.githubusercontent.com/maxmaster55/beacon/main/scripts/beacon-server.sh | sudo sh -s -- --sni www.example.com
#
# It installs sing-box (https://sing-box.sagernet.org, GPL-3.0), makes keys
# that exist only on this server, and runs a VLESS server with REALITY under
# beacon-server.service. Run it again to update sing-box: the keys, and so
# the link, stay.
#
# With --trojan or --websocket in place of --sni and its site it runs a server
# of that kind, under beacon-server-trojan.service or
# beacon-server-websocket.service. Those take any site name, so the name can
# be changed in Beacon alone. They mask less: whoever connects without the
# login finds no website. All three can run side by side on their own ports.
#
# Options:
#   --sni NAME       the site visitors without a key are shown, and whose name
#                    is sent when Beacon connects. It must support TLS 1.3.
#                    Needed the first time, but not with
#                    --trojan or --websocket
#   --trojan         set up, update or uninstall the Trojan server
#   --websocket      the same for the WebSocket server
#   --port N         the port to listen on (443)
#   --address HOST   the name or address Beacon should dial, when the one
#                    found is wrong
#   --name NAME      what to call this server in Beacon
#   --new-keys       start over with new keys and settings; the old link stops
#                    working
#   --install-only   only install sing-box, as the router needs it too
#   --from FILE      use this sing-box release tarball instead of downloading
#                    it. Its checksum must match all the same
#   --uninstall      remove the service, its keys and the sing-box it installed
set -eu

VERSION=1.14.11
SHA256_amd64=4ee312005becc6cdb9315508f42238d2908eac62cde895d2000aa278ec7feeec
SHA256_arm64=ec4d676f4f92b6f75065eb9b8e5ea9a3f4181d0624ba1517b5bebd4409bf4182
BIN=/usr/local/bin/sing-box
# Used when another sing-box, which is not ours to replace, has that place.
OWN=/usr/local/lib/beacon-server
REALITY=/etc/beacon-server
TROJAN=/etc/beacon-server-trojan
WEBSOCKET=/etc/beacon-server-websocket
UNITS=/etc/systemd/system
ACCOUNT=beacon-server

say() { printf '%s\n' "$*"; }
die() { printf 'beacon-server: %s\n' "$*" >&2; exit 1; }

sni=
port=443
address=
name=Remote
new=no
kind=reality
mode=server
from=
while [ $# -gt 0 ]; do
    case $1 in
        --sni|--port|--address|--name|--from)
            [ $# -ge 2 ] || die "$1 needs a value"
            case $1 in
                --sni) sni=$2 ;;
                --port) port=$2 ;;
                --address) address=$2 ;;
                --name) name=$2 ;;
                --from) from=$2 ;;
            esac
            shift
            ;;
        --new-keys) new=yes ;;
        --trojan) kind=trojan ;;
        --websocket) kind=websocket ;;
        --install-only) mode=install ;;
        --uninstall) mode=uninstall ;;
        *) die "unknown option $1; the top of this script lists them" ;;
    esac
    shift
done
# These end up in files and in the link.
case $sni$address in *[!A-Za-z0-9.:-]*) die "--sni and --address take a name like www.example.com" ;; esac
case $name in *[!A-Za-z0-9._-]*|'') die "--name takes letters, digits, dots and hyphens" ;; esac
case $port in *[!0-9]*|'') die "--port takes a number" ;; esac
[ "$port" -ge 1 ] && [ "$port" -le 65535 ] || die "ports go from 1 to 65535"
[ "$(id -u)" = 0 ] || die "run it as root, with sudo"

case $kind in
    reality) DIR=$REALITY service=beacon-server ;;
    trojan) DIR=$TROJAN service=beacon-server-trojan ;;
    websocket) DIR=$WEBSOCKET service=beacon-server-websocket ;;
esac
# Another of the three that is set up here.
other=
for each in "$REALITY" "$TROJAN" "$WEBSOCKET"; do
    [ "$each" = "$DIR" ] || [ ! -e "$each/config.json" ] || other=$each
done
# Whether the sing-box in $BIN came from this script.
ours() {
    [ -e "$REALITY/installed" ] || [ -e "$TROJAN/installed" ] || [ -e "$WEBSOCKET/installed" ]
}
UNIT=$UNITS/$service.service

if [ "$mode" = uninstall ]; then
    systemctl disable --now "$service.service" 2>/dev/null || true
    rm -f "$UNIT"
    if [ -n "$other" ]; then
        # The other server still needs it.
        [ ! -e "$DIR/installed" ] || : > "$other/installed"
    else
        [ ! -e "$DIR/installed" ] || rm -f "$BIN"
        rm -rf "$OWN"
        ! id "$ACCOUNT" >/dev/null 2>&1 || userdel "$ACCOUNT"
    fi
    rm -rf "$DIR"
    systemctl daemon-reload
    say "Removed."
    exit 0
fi

install_sing_box() {
    if [ "$mode" = server ] && [ -e "$BIN" ] && ! ours &&
        [ "$("$BIN" version 2>/dev/null | awk 'NR == 1 { print $3 }')" != "$VERSION" ]; then
        # Someone else's: it stays as it is, and so does what runs it.
        BIN=$OWN/sing-box
    fi
    if [ -x "$BIN" ] && [ "$("$BIN" version | awk 'NR == 1 { print $3 }')" = "$VERSION" ]; then
        return
    fi
    if [ "$mode" = install ] && [ -e "$BIN" ] && ! ours; then
        die "$BIN is there already, in another version, and is not from this script. Move it away first."
    fi
    case $(uname -m) in
        x86_64) arch=amd64 sum=$SHA256_amd64 ;;
        aarch64) arch=arm64 sum=$SHA256_arm64 ;;
        *) die "no sing-box for $(uname -m) here; amd64 and arm64 are supported" ;;
    esac
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    if [ -n "$from" ]; then
        cp "$from" "$work/sing-box.tar.gz"
    else
        say "Downloading sing-box $VERSION."
        curl -fsSL -o "$work/sing-box.tar.gz" \
            "https://github.com/SagerNet/sing-box/releases/download/v$VERSION/sing-box-$VERSION-linux-$arch.tar.gz" ||
            die "the download failed"
    fi
    printf '%s  %s\n' "$sum" "$work/sing-box.tar.gz" | sha256sum -c - >/dev/null 2>&1 ||
        die "the download is not the sing-box this script expects, so nothing was installed"
    tar -xzf "$work/sing-box.tar.gz" -C "$work" --strip-components=1
    # The service runs it as a user that is not root.
    [ "$BIN" != "$OWN/sing-box" ] || install -d -m 0755 "$OWN"
    install -m 0755 "$work/sing-box" "$BIN"
    install -d -m 0700 "$DIR"
    [ "$BIN" = "$OWN/sing-box" ] || : > "$DIR/installed"
}

for tool in curl tar sha256sum awk; do
    command -v "$tool" >/dev/null || die "$tool is not installed"
done
if [ "$mode" = install ]; then
    install_sing_box
    say "sing-box $VERSION is installed."
    exit 0
fi
command -v systemctl >/dev/null || die "this needs a server with systemd"

[ "$new" = no ] || rm -f "$DIR/link" "$DIR/config.json"
if [ ! -e "$DIR/link" ] && command -v ss >/dev/null && [ -n "$(ss -Hltn "sport = :$port")" ]; then
    # Its own server from before has the port until it is started again.
    systemctl is-active --quiet "$service.service" ||
        die "port $port is taken by another program here. Add --port and a free one, such as --port 8443"
fi
if [ ! -e "$DIR/link" ] && [ "$kind" != reality ]; then
    command -v openssl >/dev/null || die "openssl is not installed, and --$kind needs it"
elif [ ! -e "$DIR/link" ]; then
    [ -n "$sni" ] || die "add --sni and the name of a site, such as --sni www.example.com, or --trojan or --websocket"
    curl -sS --tlsv1.3 --max-time 10 -o /dev/null "https://$sni/" ||
        die "$sni does not answer over TLS 1.3 from here. Choose another site"
fi
install_sing_box
install -d -m 0700 "$DIR"

link=
if [ ! -e "$DIR/link" ]; then
    if [ -z "$address" ]; then
        # The address this server reaches the internet from. No packet is sent.
        address=$(ip -4 route get 1.1.1.1 2>/dev/null | sed -n 's/.* src \([0-9.]*\).*/\1/p')
        case $address in
            ''|10.*|192.168.*|172.1[6-9].*|172.2[0-9].*|172.3[01].*|100.6[4-9].*|100.[7-9][0-9].*|100.1[01][0-9].*|100.12[0-7].*)
                die "this server does not know its public address. Add --address and the one your provider shows" ;;
        esac
    fi
    umask 077
    if [ "$kind" != reality ]; then
        keys=$(mktemp -d)
        openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 3650 \
            -subj /CN=server -keyout "$keys/key" -out "$keys/certificate" 2>/dev/null || die "openssl made no key"
        # What Beacon knows the server by, in the form that fits in a link.
        pin=$(openssl x509 -in "$keys/certificate" -pubkey -noout | openssl pkey -pubin -outform DER |
            openssl dgst -sha256 -binary | openssl base64 | tr '+/' '-_' | tr -d '=')
        [ ${#pin} = 43 ] || die "openssl made no key"
        # A file as the lines of a JSON list.
        lines() { sed 's/.*/"&"/; $!s/$/,/' "$1" | tr -d '\n'; }
        query="security=tls&pin=$pin${sni:+&sni=$sni}"
        if [ "$kind" = trojan ]; then
            password=$("$BIN" generate rand --hex 16)
            [ -n "$password" ] || die "sing-box made no password"
            users="\"type\": \"trojan\", \"users\": [{ \"password\": \"$password\" }],"
            login=trojan://$password
            query="type=tcp&$query"
        else
            id=$("$BIN" generate uuid)
            path=$("$BIN" generate rand --hex 8)
            [ -n "$id" ] && [ -n "$path" ] || die "sing-box made no login"
            users="\"type\": \"vless\", \"users\": [{ \"uuid\": \"$id\" }],
    \"transport\": { \"type\": \"ws\", \"path\": \"/$path\" },"
            login=vless://$id
            query="type=ws&path=%2F$path&$query"
        fi
        inbound=$(cat <<EOF
    $users
    "tls": {
      "enabled": true,
      "min_version": "1.3",
      "certificate": [$(lines "$keys/certificate")],
      "key": [$(lines "$keys/key")]
    },
EOF
        )
        rm -rf "$keys"
    else
        id=$("$BIN" generate uuid)
        pair=$("$BIN" generate reality-keypair)
        private=$(printf '%s\n' "$pair" | awk '/^PrivateKey/ { print $2 }')
        public=$(printf '%s\n' "$pair" | awk '/^PublicKey/ { print $2 }')
        short=$("$BIN" generate rand --hex 8)
        [ -n "$id" ] && [ -n "$private" ] && [ -n "$public" ] && [ -n "$short" ] || die "sing-box made no keys"
        inbound=$(cat <<EOF
    "type": "vless",
    "users": [{ "uuid": "$id", "flow": "xtls-rprx-vision" }],
    "tls": {
      "enabled": true,
      "server_name": "$sni",
      "reality": {
        "enabled": true,
        "handshake": { "server": "$sni", "server_port": 443 },
        "private_key": "$private",
        "short_id": ["$short"]
      }
    },
EOF
        )
        login=vless://$id
        query="type=tcp&security=reality&pbk=$public&sid=$short&sni=$sni&fp=chrome&flow=xtls-rprx-vision"
    fi
    # Through this server to the internet, and not into its own network or
    # its provider's.
    cat > "$DIR/config.json" <<EOF
{
  "log": { "level": "warn" },
  "dns": { "servers": [{ "type": "local", "tag": "local" }] },
  "inbounds": [{
$inbound
    "listen": "::",
    "listen_port": $port
  }],
  "outbounds": [{ "type": "direct", "tag": "out" }],
  "route": {
    "default_domain_resolver": "local",
    "rules": [
      { "action": "resolve" },
      { "ip_is_private": true, "action": "reject" }
    ],
    "final": "out"
  }
}
EOF
    case $address in *:*) host="[$address]" ;; *) host=$address ;; esac
    link="$login@$host:$port?$query#$name"
else
    say "This server is set up already, so its keys and any site name stay. --new-keys starts over."
    port=$(sed -n 's/.*"listen_port": \([0-9]*\).*/\1/p' "$DIR/config.json")
fi
"$BIN" check -c "$DIR/config.json" || die "sing-box does not accept its settings"

# It runs as a user of its own that owns nothing and can read its settings.
id "$ACCOUNT" >/dev/null 2>&1 ||
    useradd --system --user-group --no-create-home --home-dir /nonexistent --shell /usr/sbin/nologin "$ACCOUNT"
chown "root:$ACCOUNT" "$DIR" "$DIR/config.json"
chmod 0750 "$DIR"
chmod 0640 "$DIR/config.json"
cat > "$UNIT" <<EOF
[Unit]
Description=The far end of Beacon's remote server
After=network-online.target
Wants=network-online.target

[Service]
User=$ACCOUNT
Group=$ACCOUNT
ExecStart=$BIN --disable-color run -c $DIR/config.json
AmbientCapabilities=CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
RestrictSUIDSGID=yes
PrivateDevices=yes
Restart=on-failure
RestartSec=5
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
EOF
chmod 0644 "$UNIT"
systemctl daemon-reload
systemctl enable "$service.service" >/dev/null 2>&1
systemctl restart "$service.service"
sleep 2
if ! systemctl is-active --quiet "$service.service"; then
    systemctl disable --now "$service.service" 2>/dev/null || true
    die "it does not stay up. The log says why: journalctl -u $service"
fi
# Only now: with a link there, the next run would keep these settings.
[ -z "$link" ] || (umask 077 && printf '%s\n' "$link" > "$DIR/link")
if command -v ufw >/dev/null && ufw status | grep -q '^Status: active'; then
    ufw allow "$port/tcp" >/dev/null
    say "Opened port $port in ufw."
fi

say ""
say "Ready. If your provider has a firewall of its own, open TCP port $port there."
say "Paste this link into Beacon, under Settings, Remote server. It is a key: keep it to yourself."
say ""
cat "$DIR/link"
