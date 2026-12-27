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
# With --trojan, --websocket or --ssh-tls in place of --sni and its site it
# runs a server of that kind, under beacon-server-trojan.service and so on.
# Those take any site name, so the name can be changed in Beacon alone. They
# mask less: whoever connects without the login finds no website. All of them
# can run side by side on their own ports.
#
# --ssh-tls puts TLS around SSH with stunnel, from the distribution's
# packages. It starts an sshd of its own for each connection, with its own
# keys and settings, that only passes traffic on: no shell, no files. The
# server's usual SSH login is not touched.
#
# Options:
#   --sni NAME       the site visitors without a key are shown, and whose name
#                    is sent when Beacon connects. It must support TLS 1.3.
#                    Needed the first time, but not with
#                    --trojan, --websocket or --ssh-tls
#   --trojan         set up, update or uninstall the Trojan server
#   --websocket      the same for the WebSocket server
#   --ssh-tls        the same for the SSH over TLS server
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
SSH_TLS=/etc/beacon-server-ssh-tls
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
        --ssh-tls) kind=ssh-tls ;;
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
    ssh-tls) DIR=$SSH_TLS service=beacon-server-ssh-tls ;;
esac
CONFIG=$DIR/config.json
[ "$kind" != ssh-tls ] || CONFIG=$DIR/stunnel.conf
# Another of them that is set up here.
other=
for each in "$REALITY" "$TROJAN" "$WEBSOCKET" "$SSH_TLS"; do
    [ "$each" = "$DIR" ] || [ ! -e "$each/link" ] || other=$each
done
# Whether the sing-box in $BIN came from this script.
ours() {
    [ -e "$REALITY/installed" ] || [ -e "$TROJAN/installed" ] || [ -e "$WEBSOCKET/installed" ] ||
        [ -e "$SSH_TLS/installed" ]
}
UNIT=$UNITS/$service.service
# Not by `id`: that also finds a user systemd made up for a running service.
has_account() { grep -q "^$ACCOUNT:" /etc/passwd; }
# For SSH over TLS, where stunnel hands each connection to an sshd of its own.
INNER=$service-in
SOCKET=/run/$INNER.sock

if [ "$mode" = uninstall ]; then
    systemctl disable --now "$service.service" 2>/dev/null || true
    rm -f "$UNIT"
    if [ "$kind" = ssh-tls ]; then
        systemctl disable --now "$INNER.socket" 2>/dev/null || true
        systemctl stop "$INNER@*.service" 2>/dev/null || true
        rm -f "$UNITS/$INNER.socket" "$UNITS/$INNER@.service"
    fi
    if [ -n "$other" ]; then
        # The other server still needs it.
        [ ! -e "$DIR/installed" ] || : > "$other/installed"
    else
        [ ! -e "$DIR/installed" ] || rm -f "$BIN"
        rm -rf "$OWN"
        ! has_account || userdel "$ACCOUNT"
    fi
    rm -rf "$DIR"
    systemctl daemon-reload
    say "Removed."
    exit 0
fi

install_stunnel() {
    [ -x /usr/sbin/sshd ] && command -v ssh-keygen >/dev/null || die "the OpenSSH server is not installed"
    if ! command -v stunnel >/dev/null; then
        command -v apt-get >/dev/null || die "stunnel is not installed. Install it, and run this again"
        say "Installing stunnel."
        { apt-get -qq update && DEBIAN_FRONTEND=noninteractive apt-get -qq install -y stunnel4; } >/dev/null ||
            die "stunnel could not be installed"
    fi
    BIN=$(command -v stunnel)
}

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

[ "$new" = no ] || rm -f "$DIR/link" "$CONFIG"
if [ ! -e "$DIR/link" ] && command -v ss >/dev/null && [ -n "$(ss -Hltn "sport = :$port")" ]; then
    # Its own server from before has the port until it is started again.
    systemctl is-active --quiet "$service.service" ||
        die "port $port is taken by another program here. Add --port and a free one, such as --port 8443"
fi
if [ ! -e "$DIR/link" ] && [ "$kind" != reality ]; then
    command -v openssl >/dev/null || die "openssl is not installed, and --$kind needs it"
elif [ ! -e "$DIR/link" ]; then
    [ -n "$sni" ] || die "add --sni and the name of a site, such as --sni www.example.com, or --trojan, --websocket or --ssh-tls"
    curl -sS --tlsv1.3 --max-time 10 -o /dev/null "https://$sni/" ||
        die "$sni does not answer over TLS 1.3 from here. Choose another site"
fi
if [ "$kind" = ssh-tls ]; then install_stunnel; else install_sing_box; fi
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
        query="security=tls&pin=$pin${sni:+&sni=$sni}"
        if [ "$kind" = ssh-tls ]; then
            install -m 0600 "$keys/key" "$DIR/tls.key"
            install -m 0600 "$keys/certificate" "$DIR/tls.pem"
            ssh-keygen -q -t ed25519 -N '' -C '' -f "$keys/host_key"
            install -m 0600 "$keys/host_key" "$DIR/host_key"
            hostkey=$(cut -d ' ' -f 1,2 "$keys/host_key.pub" | sed 's/ /%20/')
            # Beacon's own key: its 32 bytes go in the link, and the public
            # half of it here, in the form sshd reads.
            openssl genpkey -algorithm ed25519 -out "$keys/login" 2>/dev/null || die "openssl made no key"
            login=$(openssl pkey -in "$keys/login" -outform DER | tail -c 32 | openssl base64 -A | tr '+/' '-_' | tr -d '=')
            public=$({
                printf '\000\000\000\013ssh-ed25519\000\000\000\040'
                openssl pkey -in "$keys/login" -pubout -outform DER | tail -c 32
            } | openssl base64 -A)
            [ ${#login} = 43 ] && [ ${#public} = 68 ] && [ -n "$hostkey" ] || die "openssl made no key"
            printf 'ssh-ed25519 %s\n' "$public" > "$DIR/authorized_keys"
            query="$query&hostkey=$hostkey&key=$login"
            login=ssh://$ACCOUNT
        fi
        # A file as the lines of a JSON list.
        lines() { sed 's/.*/"&"/; $!s/$/,/' "$1" | tr -d '\n'; }
        if [ "$kind" = ssh-tls ]; then
            users=
        elif [ "$kind" = trojan ]; then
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
    if [ "$kind" = ssh-tls ]; then
        # IPv6 and IPv4 where there is IPv6.
        accept=$port
        [ ! -s /proc/net/if_inet6 ] || accept=:::$port
        cat > "$CONFIG" <<EOF
; port $port
foreground = yes
syslog = no
debug = warning
[ssh]
accept = $accept
cert = $DIR/tls.pem
key = $DIR/tls.key
sslVersionMin = TLSv1.3
socket = l:TCP_NODELAY=1
connect = $SOCKET
EOF
    else
        # Through this server to the internet, and not into its own network or
        # its provider's.
        cat > "$CONFIG" <<EOF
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
    fi
    case $address in *:*) host="[$address]" ;; *) host=$address ;; esac
    link="$login@$host:$port?$query#$name"
else
    say "This server is set up already, so its keys and any site name stay. --new-keys starts over."
    port=$(sed -n 's/.*"listen_port": \([0-9]*\).*/\1/p; s/^; port \([0-9]*\)$/\1/p' "$CONFIG")
fi
if [ "$kind" = ssh-tls ]; then
    run="$BIN $CONFIG"
    # It runs as a user that is not root, so nobody else can log in.
    cat > "$DIR/sshd_config" <<EOF
HostKey $DIR/host_key
AuthorizedKeysFile $DIR/authorized_keys
AllowUsers $ACCOUNT
AuthenticationMethods publickey
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
UseDNS no
LogLevel ERROR
LoginGraceTime 20
ClientAliveInterval 30
# Traffic is passed on, and nothing else.
AllowTcpForwarding local
AllowStreamLocalForwarding no
AllowAgentForwarding no
X11Forwarding no
PermitTunnel no
PermitTTY no
PermitUserRC no
MaxSessions 0
ForceCommand /bin/false
EOF
else
    "$BIN" check -c "$CONFIG" || die "sing-box does not accept its settings"
    run="$BIN --disable-color run -c $CONFIG"
fi

# It runs as a user of its own that owns nothing and can read its settings.
make_account() {
    useradd --system --user-group --no-create-home --home-dir /nonexistent --shell /usr/sbin/nologin "$ACCOUNT"
}
let_account_read() {
    chown "root:$ACCOUNT" "$1"
    chmod 0750 "$1"
    for file in config.json stunnel.conf tls.key tls.pem host_key authorized_keys sshd_config; do
        [ ! -e "$1/$file" ] || { chown "root:$ACCOUNT" "$1/$file" && chmod 0640 "$1/$file"; }
    done
}
# The first version of this script had systemd make up a user for the REALITY
# server, by the same name. While it runs no real one can be made, and sshd
# lets nobody log in as one that is made up.
first=$UNITS/beacon-server.service
if [ -e "$first" ] && grep -q '^DynamicUser=yes$' "$first"; then
    say "Moving the REALITY server to a user of its own. It stops for a moment."
    running=no
    ! systemctl is-active --quiet beacon-server.service || running=yes
    before=$(cat "$first")
    sed -i -e "s/^DynamicUser=yes\$/User=$ACCOUNT\nGroup=$ACCOUNT/" -e '/^LoadCredential=/d' \
        -e "s|\${CREDENTIALS_DIRECTORY}/config.json|$REALITY/config.json|" "$first"
    systemctl daemon-reload
    systemctl stop beacon-server.service
    if ! has_account && ! make_account; then
        printf '%s\n' "$before" > "$first"
        systemctl daemon-reload
        [ "$running" = no ] || systemctl start beacon-server.service
        die "the user $ACCOUNT could not be made, so nothing was changed"
    fi
    # The others that are set up ran as the made-up one too.
    for each in "$REALITY" "$TROJAN" "$WEBSOCKET" "$SSH_TLS"; do
        [ ! -e "$each/link" ] || let_account_read "$each"
    done
    [ "$running" = no ] || systemctl start beacon-server.service
    for each in "$TROJAN" "$WEBSOCKET" "$SSH_TLS"; do
        systemctl try-restart "${each#/etc/}.service" 2>/dev/null || true
    done
fi
has_account || make_account
let_account_read "$DIR"
guard="User=$ACCOUNT
Group=$ACCOUNT
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
RestrictSUIDSGID=yes
PrivateDevices=yes
LimitNOFILE=65536"
needs=network-online.target
if [ "$kind" = ssh-tls ]; then
    needs="$needs $INNER.socket"
    cat > "$UNITS/$INNER.socket" <<EOF
[Unit]
Description=Between stunnel and sshd, for Beacon's remote server

[Socket]
ListenStream=$SOCKET
SocketGroup=$ACCOUNT
SocketMode=0660
Accept=yes
MaxConnections=256
TriggerLimitIntervalSec=0
RemoveOnStop=yes
EOF
    # sing-box refuses private addresses by itself. Here systemd does, but
    # for this machine's own DNS.
    cat > "$UNITS/$INNER@.service" <<EOF
[Unit]
Description=One connection to Beacon's remote server
CollectMode=inactive-or-failed

[Service]
ExecStart=-/usr/sbin/sshd -i -e -f $DIR/sshd_config
StandardInput=socket
StandardError=journal
IPAddressDeny=10.0.0.0/8 100.64.0.0/10 127.0.0.0/8 169.254.0.0/16 172.16.0.0/12 192.168.0.0/16 ::1 fc00::/7 fe80::/10
IPAddressAllow=127.0.0.53
CapabilityBoundingSet=
$guard
EOF
    chmod 0644 "$UNITS/$INNER.socket" "$UNITS/$INNER@.service"
fi
cat > "$UNIT" <<EOF
[Unit]
Description=The far end of Beacon's remote server
After=$needs
Wants=$needs

[Service]
ExecStart=$run
$guard
AmbientCapabilities=CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
Restart=on-failure
RestartSec=5

[Install]
WantedBy=multi-user.target
EOF
chmod 0644 "$UNIT"
systemctl daemon-reload
[ "$kind" != ssh-tls ] || systemctl restart "$INNER.socket"
systemctl enable "$service.service" >/dev/null 2>&1
systemctl restart "$service.service"
sleep 2
if ! systemctl is-active --quiet "$service.service"; then
    systemctl disable --now "$service.service" 2>/dev/null || true
    [ "$kind" != ssh-tls ] || systemctl stop "$INNER.socket" 2>/dev/null || true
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
