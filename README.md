# Beacon

**Turn a Linux box into your home router, run from one friendly page.**

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Rust](https://img.shields.io/badge/rust-stable-orange.svg)
![Platform: Linux](https://img.shields.io/badge/platform-Linux-lightgrey.svg)

<img src="docs/screenshots/beacon-overview.png" alt="Beacon's overview: devices online, traffic and the state of the internet connection" width="100%">

Beacon makes a Linux box your home router, managed from a browser: devices,
firewall, Wi-Fi, DHCP and DNS with ad blocking, VPN, and every setting
behind them. It is one small Rust server (`beacond`) with a Rust and
WebAssembly frontend and a SQLite file, and it never hides what it does:
you can read the nftables, dnsmasq, hostapd and systemd-networkd files
your settings turn into.

Beacon started inside [Hearth](https://github.com/maxmaster55/hearth), the
home-server manager, and now lives here on its own.

## Status

The firewall rules and DNS settings are tested with real traffic in a real
kernel and a real dnsmasq, inside network namespaces. So are applying and
undoing with systemd-networkd, the remote server with sing-box, and fair
sharing for a modem on the home subnet. Nothing here has run on a real
router yet: the parts that drive hostapd, pppd and WireGuard, and fair
sharing for the other connection types, are written from their
documentation and are untested.
Expect problems on first contact, and read "Before Beacon touches a real
network" below.

## Layout

| Path | What it is |
| --- | --- |
| `crates/proto` | The messages `beacond` and the page exchange |
| `crates/kit` | Server parts: SQLite, login, jobs, alerts, notifications |
| `crates/beacond` | The server |
| `crates/web` | The frontend: Leptos components compiled to WebAssembly (`shell/`, `pages/`, `ui/`, plus the store, springs and mascot) |
| `web/` | The page: `index.html`, `beacon.css`, icon, manifest |
| `scripts/` | Build and check scripts |

Motion is [weave-motion](https://github.com/maxmaster55/weave-motion)
springs, charts are [weaver-charts](https://github.com/maxmaster55/weaver-charts),
icons are [weaver-icons](https://github.com/maxmaster55/weaver-icons), and
the mascot is [material-mascot](https://github.com/maxmaster55/material-mascot)'s
`mascot-core`, painted on a canvas in the theme's colour.

## Install on a router

On Debian, Ubuntu or Raspberry Pi OS, as root:

```sh
curl -fsSL https://raw.githubusercontent.com/maxmaster55/beacon/main/scripts/install.sh | sudo sh
```

It installs the programs Beacon drives (nftables, dnsmasq, hostapd and the
like) and the [latest release](https://github.com/maxmaster55/beacon/releases/latest),
which runs as root under `beacon.service`. Then it prints the page's
address, on port 8788, and the setup code for the first visit. **Your
network stays as it is** until you choose ports on that page and press
Apply; read [this](#before-beacon-touches-a-real-network) before you do.

- `--port N` serves the page on another port, and `--with-sing-box` also
  installs what [Remote server](#going-out-through-a-remote-server) needs.
  With the command above, options go after `sudo sh -s --`. `--help` lists
  the rest.
- **Releases** are for amd64 so far. `beacond` in them is linked with musl,
  so an older distribution's libraries do not matter.
- **Updates.** Beacon looks for a new release once a day and downloads it;
  its checksum must match the published one. It is installed when you press
  Update in Settings, Password and system, and Beacon restarts into it.
  Pre-releases are skipped. Running the installer again updates too.
- **Going back.** The version before the last update from Settings is kept:

  ```sh
  cd /usr/local && sudo mv bin/beacond.prev bin/beacond && sudo rm -r share/beacon/web && sudo mv share/beacon/web.prev share/beacon/web && sudo systemctl restart beacon
  ```

  To a version before 0.1.5, first see the end of [Fair sharing](#fair-sharing).

- **Removing.** `sudo beacon-uninstall` removes Beacon and keeps its
  settings; `--purge` deletes those as well. Restart the machine
  afterwards, and its network is as it was before Beacon.

`sh scripts/release.sh` builds the release files.

## Build and run

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version "$(sh scripts/build-web.sh --bindgen-version)"

sh scripts/build-web.sh          # the frontend -> web/pkg
cargo build --release -p beacond
target/release/beacond           # http://127.0.0.1:8788
```

Run it from the project root, or pass `--web`. To try it without touching
anything real, add `--demo`: Beacon simulates a home network of ten devices.

When `beacond` and the page are updated to a version that talks
differently, an open page reloads itself to fetch the matching one. Pages
opened before that check existed (before protocol version 2) cannot, and
need one reload by hand after the update.

The first visit sets a password. From another machine it also asks for the
six-digit setup code `beacond` prints at start. There are six themes,
OP Night and Night being the dark ones; until you pick, the page follows your system's
light or dark setting.

- **Overview.** Whether the internet is up, how fast it is going, latency,
  what was used today and how much of the data budget is left, who is using
  the most right now, and each connection the router has.
- **Devices.** Everything that has joined, by name, maker and kind, and what
  each used today and this billing period. Per device: block it, reserve
  its address, give it a bedtime, limit its speed, wake it. A device you
  have not seen before raises an alert.
- **Alerts.** What needs you, at the top of the Overview and, if you give an
  address, pushed through ntfy or a webhook. One you dismiss stays away until
  it gets worse or happens again later; Settings can show it again.
- **Firewall.** Port forwards, your own rules between zones (home,
  internet, guest, VPN, the router), and the built-in rules in words.
- **Settings.** Internet (automatic, fixed address or PPPoE; MTU, IPv6),
  the home network and the addresses it hands out, DNS with blocklists and
  local names, Wi-Fi with a guest network, WireGuard VPN with QR codes,
  fair sharing (SQM), a data budget, a dynamic name, static routes,
  diagnostics, alerts, backup and earlier versions.
- **Remote server.** Sends the whole home, or the devices you choose,
  through a server you rent elsewhere. See
  [below](#going-out-through-a-remote-server).
- **Go anywhere.** Ctrl+K (Cmd+K) jumps to any device, page or section.

## Changes cannot lock you out

Nothing you change touches the system until you press **Apply**. Beacon
then loads the new settings and gives you a minute to press **Keep**. If
the change cut you off from the router, nobody presses Keep, and the
earlier settings come back by themselves. Every kept change is saved as a
version you can load again.

## How it changes the machine

| What | How |
| --- | --- |
| Ports, bridges, addresses, WireGuard | Units in `/run/systemd/network`, then `networkctl reload` |
| Firewall, NAT, forwards, per-device rules | The nftables table `inet beacon`, replaced as a whole |
| Counting and limiting each device's downloads | The nftables table `bridge beacon_meter`, replaced as a whole. It is loaded after `inet beacon`, on its own: if the kernel refuses it, only the count and the download limits are missing |
| The modem on the home subnet | The nftables table `bridge beacon`, in that mode only |
| DHCP, DNS, blocking | A `dnsmasq` that `beacond` runs and restarts if it dies |
| Wi-Fi | A `hostapd` that `beacond` runs |
| PPPoE | A `pppd` that `beacond` runs |
| Fair sharing | `tc` with CAKE on the internet port and the home bridge. With the modem on the home subnet: CAKE behind a `prio` queue on the modem's port, and on a `beacon-down` device; see [below](#fair-sharing) |
| Remote server | A `sing-box` that `beacond` runs, a `beacon-tun` device, and routing rules 3050 and 3051 with table 3050 |

Beacon only ever touches its own tables and its own units, so other rules on
the machine (Docker's, for one) stay as they are. The units live in `/run`,
which is cleared at boot: remove Beacon and restart, and the machine is as
it was. `beacond` puts the kept settings back each time it starts, so run
it as a system service, which the [installer](#install-on-a-router) sets up.

On a machine with Docker, Docker sets the kernel's forwarding policy to
drop. Beacon adds a chain to Docker's `DOCKER-USER` so home traffic still
passes; its own table still decides what is allowed. Ports that Docker
publishes stay reachable from the internet, as on any Docker host.

`beacond --render DIR` writes the files your settings turn into without
applying anything; add `--config FILE` to render a settings export.

If systemd-networkd is not running, `beacond` starts it, but only once there
is a network for it to run.

| Flag | Default | Meaning |
| --- | --- | --- |
| `--bind ADDR` | `127.0.0.1:8788` | Address to listen on |
| `--web DIR` | `./web` | Folder with `index.html` and `pkg/` |
| `--data DIR` | `/var/lib/beacon` as root, else `~/.local/share/beacon` | Database and generated files |
| `--demo` | off | Simulate a home network; nothing real is touched |
| `--render DIR` | | Write the generated files to `DIR` and exit |
| `--config FILE` | | With `--render`: use this settings export |

It needs `systemd-networkd`, `nft` and `dnsmasq`; `hostapd` and `iw` for
Wi-Fi, `wg` to show who is connected to the VPN, `tc` for fair sharing,
`pppd` for PPPoE, `sing-box` for the remote server. Settings, Diagnostics
lists which are missing.

## Data budget

If your provider allows so much data a month, switch on Settings, Data
budget. Beacon keeps what was used each day, and warns when a share of
the allowance is gone, when it is all gone, and when one day uses more
than its share of what is left. Each device's use this period is on its
page and in the device list.

It can do more than warn, under "When it runs low", once the allowance is
used up or a day has used its share (with that warning on):

- **Slow devices down**: each device it holds is held to a speed of its
  own (2 Mb/s unless you choose another, never below 1), on top of any
  limit it has. Either the devices you chose on their pages ("Hold back
  when the allowance runs low"), or every device except those whose limit
  is "No limit" and access points.
- **Cut chosen devices off**: the devices you chose lose the internet, as
  in their bedtime. Never every device.

A day's hold lifts at midnight; a hold for a used-up allowance lifts when
the period renews, or as soon as a new figure from your provider or a
larger allowance shows data left. To lift the holds yourself, press "Full
speed until midnight" (they come back tomorrow if the budget is still
low), or set "When it runs low" to "Only warn", or switch the budget off,
and apply. Applying anything else, or restarting `beacond`, does not lift
them: they are worked out again every two seconds and put back in the
firewall within one.

The holds live in the firewall as three sets. Emptying them by hand, with
`nft flush set inet beacon paused`, `nft flush set inet beacon slowed`
and `nft flush set bridge beacon_meter slowed`, lifts them, bedtimes
included, until a device's hold or bedtime begins or ends, when Beacon
writes the sets again; any apply or restart of `beacond` writes them
again as well.

What Beacon counts, in its own firewall rules:

- **The line** is everything the router itself exchanges with the
  internet: what it routes for home devices, its own updates and
  blocklists, its containers, and the VPN. With the modem on the home subnet
  and fair sharing on, it also has the packets that fair sharing drops to
  slow a sender down, as the provider does. A device's own count does not.
- **A device's upload** is what it sends out to the internet through the
  router.
- **A device's download** is what the router passes it from any address
  outside the home and guest networks. That is mostly the internet, but
  it also takes in what VPN devices and containers on the router send it.
- With the modem on the home subnet, only IPv4 through Beacon is counted.
  A device that uses the modem as its gateway, or IPv6 that the modem
  hands out itself, is counted neither per device nor in the line.

Beacon also cannot count while it is not running; it saves its count
every half minute, so stopping it loses up to that much. The provider
counts in its own way, so its figure is the one that matters, and it
corrects the total. Enter what the provider's app or account page says
under "What your provider says", and Beacon goes by that, plus what it
counts from then on, until the period renews. A figure must be less than
an hour old: what was used since the provider took it is not in it.

**Is it counted right?**, on the same page, puts the two counts side by
side: what the provider and Beacon each counted between the first figure of
the period and the latest. Within a tenth they agree. When the provider
counted more, something went around Beacon (the modem's own Wi-Fi, IPv6 from
the modem) or Beacon was off; otherwise the bill is worth a question.

A program can do the same: write the figure to `quota-reading.json` in
Beacon's data folder (`/var/lib/beacon` as root). Beacon reads it within
two seconds of it changing; one it cannot use says why in Activity. Write
it to another name and rename it, so it is never read half written.

```json
{"remaining": 39996882944, "total": 150323855360, "renews_on": "2026-12-17", "taken_at": 1764540000}
```

`remaining` and `total` are bytes, `renews_on` is the day the allowance
renews (or `""` when the provider does not say), and `taken_at` is when
the provider gave the figure, in Unix seconds (`0` for now). A figure
refused only because of the router's clock (taken in the future, or more
than an hour ago) is tried again until the clock agrees.

### Logging in to the provider

For WE (Telecom Egypt), Beacon can read the figure itself: under "What
your provider says", choose "My WE account", enter the landline number
with its area code and the my.te.eg password, and apply. Beacon then logs
in to the account the way the my.te.eg site does, adds up the line's
current allowances (the main quota and any add-ons that have not ended
or been used up), takes the main quota's end as the renewal date, and
uses that figure as if you had entered it. The panel says when it last
read one, or why the last try failed; "Fetch now" asks at once.

- **What is stored.** The number and password are settings like the
  PPPoE password: in Beacon's database, in settings exports and the
  settings file, and shown to whoever is logged in to the page. Changes
  name the password without showing it. The session WE hands out is
  never stored.
- **Who sees the number.** It goes to my.te.eg, and also to TE's captcha
  service, `captcha.te.eg`, which the login asks for a token first.
- **How often.** Two minutes after Beacon starts or the login is
  changed, then every six hours. Never twice within 15 minutes, restarts
  included, and "Fetch now" is refused within that time too.
- **Captchas.** Logins close together make WE ask for an image captcha
  (three or four within a few minutes did), which nobody is there to
  solve. Beacon then waits the usual six hours, and twelve and then
  twenty-four while it keeps failing. Every other failure waits the same
  way. Activity says each new reason once, not every try.
- **A wrong password** stops the logins until the number or password is
  changed (or "Fetch now" is pressed), so the account is not locked.
- **It can break.** The API is the site's own, unofficial and
  undocumented, and WE can change it at any time. Beacon then says why
  it could not read the figure, and the budget goes on with the last one
  and its own count.

The demo never contacts WE: it makes a figure up a moment after the
login is set. Logging in needs the `hmac` crate (and `ureq`'s cookie
support), for the request signatures and the session.

## Speed limits

Each device can have a limit of its own, down and up, on its page; Fair
sharing sets one for every device without its own; and a device set to
"No limit" has neither, and is never slowed by the data budget. An access
point, by its type on its page, has no house default and is not slowed as
one of "every device": the devices behind it reach the router as one, and
would share one limit. A limit of its own, or holding it back, still
applies to it. Limits go
by the device's hardware address, so a device keeps its limit when its
address changes. A limit on a device without a reserved address used to
do nothing; it now holds.

Limits are policers in the firewall: what goes over is dropped. A device
that has been quiet may go over by about a second's worth, and measured
over a few seconds it reads about a third over its limit. Uploads
are held at the router before they leave. Downloads are held as the
router hands them to the device, after they have crossed the provider's
line, so a limit saves data only because senders slow down when their
packets are dropped. Download limits live in the meter table: if the
kernel refuses it, the alert says downloads are neither counted nor
limited, and only uploads are held.

Limits and holds apply only to what a home device exchanges with the
internet. The router itself (this page, SSH, DNS, DHCP, over IPv4 or
IPv6), what VPN devices and the router's containers send, and traffic
between devices at home always go at full speed. With the modem on
the home subnet, nothing Beacon does to the modem's own hardware address
can hold the home network's downloads, which reach it from the modem.

## Fair sharing

When a line is full, packets wait in the modem, in one long queue, and a
game waits behind an upload. Fair sharing holds the internet to a little
less than the line can do. The queue then forms in Beacon, where
[CAKE](https://www.bufferbloat.net/projects/codel/wiki/Cake/) keeps it short
and lets the devices take turns. It needs the line's real speeds, as a speed
test measures them with nothing else running. They may have decimals.

With DHCP, a fixed address or PPPoE, CAKE is on the internet port for
uploads and on the home bridge for downloads, at 95% of those speeds.

With the modem on the home subnet, the modem's port also carries what
devices at home send each other, so it works on packets, not on the port:

- **Uploads** are what leaves the modem's port for an address outside the
  home. They go through CAKE behind a small `prio` queue on that port.
- **Downloads** are what enters it from an address outside. They go through
  CAKE on a device called `beacon-down`.
- **Everything else** passes both: traffic at home, ARP, DHCP, broadcast,
  multicast, and networks you reach through another device at home (Settings,
  Static routes). What the router itself, its containers and its VPNs
  exchange with the internet is included.
- **Each device gets the same share**, and within it each connection. CAKE
  finds the device behind the router's address, so many connections do not
  buy a bigger share. The router counts as a device, and so does each of its
  containers. What goes through the [remote
  server](#going-out-through-a-remote-server) is one connection of the
  router's, and is not shared out by device.
- **The speed is 85% of what you enter**, and each packet counts as 44 bytes
  bigger than it is. A modem on the home subnet usually has a DSL line, and
  what such a line adds to a packet depends on its kind: PTM adds up to about
  30 bytes, ATM cuts everything into cells and adds a tenth or more. Beacon
  cannot see which it is. This leaves room for either; on a PTM line it is
  more than needed. To tune it, fill the line and watch ping: if it climbs,
  enter lower speeds; if not, try higher ones.
- **IPv6 is not included.** Beacon has none in this mode. If the modem hands
  out its own, switch that off there, or it fills the line past the queues.
- A device on the modem's own Wi-Fi that uses the modem as its gateway never
  reaches Beacon, and is not included either.
- **A public name used at home.** If a device at home opens something at home
  by the name the internet knows it by, its traffic goes to the modem and
  back, and is held to the line's speed. A DNS record for that name with the
  home address (Settings, DNS) keeps it at home.

`tc -s qdisc` shows both queues and what passed them. What Beacon adds
carries marks of its own (handle `bea:`, filter block 3050, the name
`beacon-down`), and it removes only that. If something else already queues or
filters traffic on that port, Beacon refuses to switch fair sharing on and
says so. Switching it off in Settings takes it all away. To do that by hand,
with `eno1` the modem's port, stop Beacon first, or it puts back what is
missing. Until it runs again there is no DHCP and no DNS:

```sh
sudo systemctl stop beacon
sudo tc qdisc del dev eno1 ingress; sudo tc qdisc del dev eno1 root; sudo ip link del beacon-down
```

Beacon before 0.1.5 does not start with settings that hold a speed with
decimals, and does not clear these queues. Before you go back to one, enter
whole numbers, switch fair sharing off, apply, and press Keep.

`check-fair-sharing.py` tests all of this with real traffic over a pretend
line of 21 Mb/s down and 2.8 up. It has not been tried on a real one.

## Going out through a remote server

Websites then see that server's address instead of yours, and your provider
sees one encrypted connection. (The VPN is the other direction: it lets
your phone into the home from outside.)

1. On the server, a small Debian or Ubuntu one with systemd:

   ```sh
   curl -fsSL https://raw.githubusercontent.com/maxmaster55/beacon/main/scripts/beacon-server.sh | sudo sh -s -- --sni www.example.com
   ```

   `--sni` is the website the connection should look like. Choose one that
   supports TLS 1.3. The script installs
   [sing-box](https://sing-box.sagernet.org) (checked against a pinned
   checksum), makes keys that exist only there, and prints a link.

   To change the site name in Beacon whenever you like, use `--trojan`,
   `--websocket` or `--ssh-tls` in place of `--sni` and its site. All of them
   can run side by side, each on a port of its own (`--port 8443`).
2. On the router, install sing-box too: the same command with
   `--install-only` in place of `--sni` and its site.
3. In Beacon: Settings, Remote server, Paste a link, Test the connection.
   Switch it on, then Apply.

| Kind | What the line shows | The server needs |
| --- | --- | --- |
| VLESS with REALITY | A visit to the site you chose | Nothing but the script above |
| VLESS over WebSocket and TLS | The same | The script with `--websocket`. Or a domain and a certificate, and then only that name, also behind a CDN |
| Trojan | A visit to whatever site name you type in Beacon | The script with `--trojan`. Or a domain and a certificate, and then only that name |
| SSH over TLS | A visit to whatever site name you type in Beacon | The script with `--ssh-tls`, or any server with stunnel in front of SSH. No UDP |
| SSH | SSH | An account. No UDP, so some calls and games do not work |

REALITY masks best, but a server takes one site name. The script's other
servers take any name, and Beacon knows the server by its key: any other key is
refused, so nobody can stand in for it. The cost is in the masking. Someone
who connects to a REALITY server to check finds the real site there. With
the others they find a certificate that is not for that site, and no site.

When the server stops answering, the devices that use it have no internet
until it is back, and nothing leaves with your own address. You can choose
the normal way out instead. Lookups go through the server too, after
Beacon's blocking. The devices that use it get no IPv6 internet. The
router's own traffic, such as blocklists, takes the normal way.

With the modem on the home subnet, turn off IPv6 on the modem as well. It
hands out its own IPv6 addresses there, and that traffic goes straight to
it, past Beacon and past the server.

It hides your address and which sites you visit from your provider and the
sites. It is not anonymity: whoever runs the server's data centre can see
where its traffic goes, and sites you log in to still know you. Some
countries and providers restrict such tunnels, so check the rules where you
and the server are.

`check-net-tunnel.py` tests all of this with real sing-box traffic for
every kind but plain SSH, between pretend machines. It has not been run on
router hardware, and of all kinds only WebSocket has been tried over the real
internet.

## Getting past site filters

Some providers block sites by reading the site's name, which a browser
sends in the open at the start of every secure connection. Settings, Filter
bypass changes how that start is sent, so the filter does not recognise it.
It needs no server, and only the first packets of a connection are handled:
the rest stays in the kernel at full speed.

| How | What goes out | Gets past a filter that |
| --- | --- | --- |
| Split | The name, cut in two, in order | Looks at each packet by itself |
| Split, last part first | The same, backwards | Also joins packets in the order they come |
| Decoy first | A packet naming another site, then the same, backwards | Also puts packets in their right order |

**Find what works** tries them on a site you name, from the router itself,
and fills in the first that opens it. By hand, start with the first and go
on to the next if a site stays blocked. The
decoy is made so that a server throws it away: it dies after a set number of
routers, and it carries a TCP signature nobody asked for. A server that takes
it all the same will fail to load.

- It works on HTTPS over TCP, port 443. QUIC is refused, so browsers fall
  back to that; you can turn this off.
- It is not a tunnel and hides nothing: the provider sees the addresses you
  connect to. A site blocked by address, or by the provider's own DNS, needs
  the remote server or another DNS server.
- What already goes through the remote server is left alone, and so is what
  the router itself fetches.
- If beacond stops, connections go out unchanged and the filter works again.
- It needs nftables' `queue` in the kernel, which distributions' kernels have.

`check-disguise.py` tests all of this against three pretend filters. It has
not been tried against a real provider's.

## Before Beacon touches a real network

- Run `beacond` as root. Without root it shows the network and applies nothing.
- Make sure nothing else manages the ports you give it. On a machine with
  NetworkManager, mark them unmanaged first.
- Do the first apply with a screen and keyboard on the machine, or over a
  port you are not handing to Beacon. `check-net-apply.py` tests applying and
  undoing with systemd-networkd, but not on real hardware.
- If you reach the machine from the internet side (SSH, or this page), add
  a firewall rule that allows it before you apply: the internet side is
  closed by default.
- Look at the files first: Settings, Backup and versions, "What Beacon writes".

## Security

- **Login.** One admin password each, stored as an Argon2 hash. Sessions
  last 30 days, survive restarts, and are stored hashed. Five wrong
  passwords lock logins for a minute.
- **No HTTPS built in.** On a network you do not fully trust, put a reverse
  proxy with TLS in front, or the password crosses the network in the clear.
- **Beacon runs as root**, and so do the dnsmasq, hostapd and sing-box it
  starts. Its page is reachable from the home network and the VPN, never from the
  internet side.
- **Keys.** The router's WireGuard key never leaves the server except in a
  settings export. A VPN device's key is shown once, when you add it, and
  is not stored.
- **The remote server's login** is stored on the router in files only root
  can read, and is in a settings export. The page shows an SSH private key
  to nobody once it is saved.

To reset a password, stop the server, run
`sqlite3 <data>/beacon.db "DELETE FROM meta WHERE key = 'password_hash'"`
, and start it again.

## Check it

```sh
cargo test
python3 scripts/check-net-rules.py    # firewall and DNS, with real traffic in namespaces
python3 scripts/check-shared-subnet.py   # the same for a modem on the home subnet
sudo python3 scripts/check-net-apply.py   # beacond for real, in namespaces: apply, undo, restart
sudo python3 scripts/check-net-tunnel.py  # the remote server, with real sing-box traffic
sudo python3 scripts/check-disguise.py    # getting past site filters, with real TLS
sudo python3 scripts/check-fair-sharing.py   # fair sharing with a modem on the home subnet
sh scripts/check-install.sh           # what the installer would do, changing nothing
python3 scripts/check-net-server.py   # beacond over HTTP and WebSocket
python3 scripts/check-net-web.py      # the page in a headless browser
python3 scripts/check-net-web.py --only motion   # just how lists and widgets move
```

## API

Everything the page does goes through a JSON + WebSocket API, usable from
scripts and apps with a bearer token. See [docs/api.md](docs/api.md).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md), and [SECURITY.md](SECURITY.md) for
reporting vulnerabilities. This project follows the
[Contributor Covenant](CODE_OF_CONDUCT.md).

## Licence

[MIT](LICENSE).
