# Beacon security and bug review (2026-12)

Scope: everything network-facing first — auth and sessions, HTTP and
WebSocket handlers, file paths, command and config-file generation, the
privileged helper — then the rest. Each finding was confirmed by reading the
code again and, where practical, a failing test before the fix.

Checked and found sound: Argon2 passwords and hashed session tokens; Origin
vs Host check on every request (CSRF); names and values written into
generated config files (dnsmasq, hostapd, smb.conf, rclone, nginx) are
validated against line breaks and control characters; ping/trace targets
are validated DNS names or IPs; file API paths refuse `..` and symlinks
that lead outside the root; commands are built as argument lists, never
through a shell string.

## High and medium (fixed)

| ID | Where | Problem | Status |
|----|-------|---------|--------|
| M1 | `crates/beacond/src/ws.rs` | `/ws` checked the session only at upgrade; after logout or a password change an open socket kept full control of the router. | Fixed in #9: re-check before each send and command; `check-net-server.py` test fails on old code. |
| M2 | `crates/kit/src/auth.rs` | A request relayed by a reverse proxy on the same machine counted as local and could skip the setup code. | Fixed in #8: any proxy header means not local. |

## Low (open, tracked in one issue)

| ID | Where | Problem |
|----|-------|---------|
| L1 | `kit/src/auth.rs` | The login lockout (5 failures → 60 s) is global, not per client: anyone on the LAN can keep the owner from logging in by failing logins. Per-IP buckets would fix it, but behind a proxy every client shares one address. |
| L2 | `*d/src/main.rs` | The daemon speaks plain HTTP. Documented: use a VPN or HTTPS proxy off the LAN; cookies are `HttpOnly; SameSite=Strict` but not `Secure`. |
| L3 | `kit/src/auth.rs` | Bearer tokens share the 30-day session lifetime and cannot be listed or revoked one at a time (only by logout or password change). |
| L4 | `scripts/check-net-server.py` | The end-to-end check expected protocol version 4 after `VERSION` became 5, so it always failed (fixed in #9). Nothing runs it in CI. |
| L5 | repo | A compiled `scripts/__pycache__/*.pyc` was tracked (removed in the OSS-prep PR). |
