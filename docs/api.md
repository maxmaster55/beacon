# Beacon remote-management API

`beacond` serves its web UI and its API from one HTTP port. A remote client
(the Android app, a script) uses the same API the page uses: a few JSON
endpoints for logging in, then one WebSocket that carries every reading and
every change.

The types are defined in Rust in `crates/proto/src/net.rs` (`ServerMsg`,
`ClientMsg`, `Snapshot`, `Config` and what they hold). That file is the
source of truth; this page says how to reach it.

## Base URL

- Default listen address: `127.0.0.1:8788` (`--bind ADDR` to change it, for
  example `--bind 0.0.0.0:8788`). On a router it is usually bound to the LAN
  address or put behind a reverse proxy.
- Plain HTTP. Use HTTPS through a reverse proxy, or a VPN (Beacon's own
  WireGuard peers work), when the client is not on the LAN.
- `beacond --demo` serves made-up data, good for building a client.

## Authentication

One admin password, stored as an Argon2 hash. A login makes a session: a
random 256-bit token, valid 30 days. Only its SHA-256 is stored.

A session can be presented two ways, and both are the same session:

| Client  | How                                                 |
|---------|-----------------------------------------------------|
| Browser | `beacon_session` cookie (HttpOnly, SameSite=Strict) |
| App     | `Authorization: Bearer <token>` header              |

An app gets the token by adding `"token": true` to the login (or setup)
body; the reply then carries it. If a request has an `Authorization: Bearer`
header, only that is checked, never the cookie.

Rules that apply to every request:

- If an `Origin` header is present it must match `Host` (else `403`).
  Native apps send no `Origin`, so this does not affect them.
- Five wrong passwords lock logins for 60 seconds (`429`).
- Errors are JSON: `{"error": "text for a person"}`.
- Changing the password ends every other session, bearer tokens included.

### `GET /api/session`

No auth. What the login screen needs to know.

```json
{ "setup": false, "needs_code": false, "authed": true }
```

- `setup`: no password set yet; call `/api/setup`.
- `needs_code`: setup from anywhere but the machine itself needs the 6-digit
  setup code `beacond` prints to its log when it starts.
- `authed`: the request carried a live session (cookie or bearer).

### `POST /api/setup`

Sets the first password. Only works while none is set (`409` after).

```json
{ "password": "at least 8 chars", "code": "123456", "token": true }
```

Reply as for login.

### `POST /api/login`

```json
{ "password": "...", "token": true }
```

`200`:

```json
{ "ok": true, "token": "64 hex chars", "expires_in": 2592000 }
```

`token` and `expires_in` (seconds) are only there when `"token": true` was
sent. A `Set-Cookie` is sent either way; an app can ignore it.
`401` wrong password, `429` locked out.

### `POST /api/logout`

Ends the session the request carries (bearer or cookie). Always
`{"ok": true}`.

### `POST /api/password`

Auth required.

```json
{ "current": "...", "new": "..." }
```

Ends every other session; the caller's stays valid.

## The WebSocket: `GET /ws`

Auth required (bearer header or cookie on the upgrade request; `401`
otherwise). Text frames, one JSON object each, tagged by `"type"` in
snake_case.

On connect the server sends, in order:

1. `hello` — `{"type":"hello","version":11,"demo":false,"events":[...],"jobs":[...],"notify_url":"","tools":[...],"beacon":"0.1.0"}`.
   `version` is `net::VERSION`; it goes up whenever a message changes shape.
   A client should check it and say so when it does not match. `beacon` is
   the server's own version.
2. `snapshot` — the live state (see below), then again every couple of
   seconds while connected.
3. `staged` — the saved configuration, the draft and any apply waiting to be
   kept.

Each alert in a snapshot: `key, level` (`info`/`warn`/`critical`), `text,
since, dismissed`. A dismissed alert is still true, but was put away: a client
hides it, and nothing is pushed about it until it gets worse, or goes away for
an hour and happens again. One that was not dismissed and comes back within
the hour is in the list again, but is an `event` and pushed only when it is
worse than before, or once it has lasted for five minutes. What is known
outlives a restart. That a problem ended is an `event`, and is pushed
when it was `critical`. A device is new (`is_new`, and an alert `new:<mac>`)
once it has been on the network for 20 seconds; the alert is `info`, and not
pushed, for one that gives no name and invented its address.

### Server → client (`ServerMsg`)

| `type`      | Fields                                                    |
|-------------|-----------------------------------------------------------|
| `hello`     | `version, demo, events, jobs, notify_url, tools, beacon`  |
| `snapshot`  | `host, uptime_secs, internet, links, devices, dns, firewall, peers, tunnel, disguised, alerts, budget` |
| `staged`    | the `Staged` struct: config, draft, pending apply         |
| `event`     | `time, app, text` — one line of the activity list          |
| `error`     | `text` — an action was refused                            |
| `notice`    | `text` — an action worked                                 |
| `job`       | `id, title, state` (`running`/`done`/`failed`), `line`    |
| `history`   | `range` (`hour`/`day`/`week`), `points`                   |
| `file`      | `kind, name, text` — a generated config file              |
| `revisions` | `list` — earlier configurations                           |
| `lookups`   | `list` — recent DNS lookups                               |
| `peer_added`| `name, config, qr_svg` — a new WireGuard peer, shown once |
| `settings`  | `notify_url`                                              |
| `release`   | `current, latest, ready, can_install, text` — Beacon's own version and a newer one |

### Client → server (`ClientMsg`)

| `type`           | Fields               | What it does                          |
|------------------|----------------------|---------------------------------------|
| `set_draft`      | `config`             | Replace the draft (validated)         |
| `discard`        |                      | Drop the draft                        |
| `apply`          |                      | Put the draft on the system           |
| `keep`           |                      | Keep what was applied (within 60 s, else it reverts) |
| `revert`         |                      | Go back to before the last apply      |
| `rename_device`  | `mac, name`          |                                       |
| `seen_device`    | `mac`                | Mark a new device as seen             |
| `forget_device`  | `mac`                | Forget a device that is away          |
| `wake`           | `mac`                | Wake-on-LAN                           |
| `add_peer`       | `name`               | New WireGuard peer → `peer_added`     |
| `tunnel_link`    | `link`               | Fill in the remote server from a `vless://`, `trojan://` or `ssh://` link |
| `test_tunnel`    |                      | Try the draft's remote server → `notice` or `error` |
| `find_disguise`  | `site`               | Try each filter bypass method on a site, put the first that works in the draft → `notice` or `error` |
| `diagnose`       | `probe, target`      | Ping/trace/lookup → `job` lines       |
| `history`        | `range`              | → `history`                           |
| `show_file`      | `kind, draft`        | → `file`                              |
| `revisions`      |                      | → `revisions`                         |
| `restore`        | `id`                 | Load a revision into the draft        |
| `import`         | `json`               | Load an exported config into the draft|
| `lookups`        |                      | → `lookups`                           |
| `update_lists`   |                      | Fetch blocklists now                  |
| `set_notify`     | `url`                | Notification webhook                  |
| `test_notify`    |                      |                                       |
| `dismiss_alerts` | `keys`               | Put alerts away. One about a new device marks it as seen |
| `restore_alerts` | `keys`               | Show dismissed alerts again           |
| `set_reading`    | `reading`            | Data-budget figure from the provider  |
| `clear_reading`  |                      |                                       |
| `release_budget` |                      | Lift budget holds until midnight      |
| `fetch_reading`  |                      | Ask the provider now                  |
| `release`        |                      | What is known of a newer Beacon → `release` |
| `check_release`  |                      | Look for one on GitHub and download it → `release` as it goes |
| `install_release`|                      | Install it and restart. The connection closes |

Example:

```json
{"type":"wake","mac":"aa:bb:cc:dd:ee:ff"}
```

Changing settings is two-step on purpose: `set_draft` then `apply`, then
`keep` within a minute. A change that cuts the client off is undone by
itself when no `keep` arrives.

## Static files

Everything else under `/` is the web UI (`--web DIR`).

## Example (curl)

```sh
T=$(curl -s http://router.lan:8788/api/login \
      -H 'content-type: application/json' \
      -d '{"password":"…","token":true}' | jq -r .token)
curl -s -H "Authorization: Bearer $T" http://router.lan:8788/api/session
websocat -H "Authorization: Bearer $T" ws://router.lan:8788/ws
```
