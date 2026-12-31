#!/usr/bin/env python3
"""Drive Beacon's real frontend in headless Firefox and check how it behaves.

Usage, from the project root, after `cargo build -p beacond` and
`sh scripts/build-web.sh`:

    python3 scripts/check-net-web.py [--beacond PATH] [--out DIR] [--firefox PATH] [--only MODE]

Starts `beacond --demo` on a copy of web/ with a probe script added and
opens it in a throwaway Firefox profile. The "tour" mode logs in and uses
the page the way a person would: blocks a device, applies, keeps, edits
settings, adds a VPN device. The other modes open one page each for a
screenshot. Prints one line per check, saves screenshots to --out, and
exits non-zero if any check fails. Needs only python3 and Firefox.
"""

import argparse
import http.server
import importlib.util
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# The report server and port helper live in checklib.py.
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import checklib as check_web  # noqa: E402
Reports, free_port = check_web.Reports, check_web.free_port

PROBE = r"""
<img src="http://127.0.0.1:__REPORT__/hold" alt="" width="1" height="1" style="position:absolute;opacity:0">
<script>
(() => {
  const MODE = "__MODE__";
  // Keep the real session/protocol, but control snapshot timing for motion checks.
  const feed = { snapshot: null, frozen: false, send: null };
  if (MODE === "version") {
    // Pretend the server speaks an older protocol than this page, and that
    // the page has already reloaded once for it. (The reload itself would
    // end the screenshot this check is driven by.)
    sessionStorage.setItem("beacon-reloaded-for", "1");
    const handler = Object.getOwnPropertyDescriptor(WebSocket.prototype, "onmessage");
    Object.defineProperty(WebSocket.prototype, "onmessage", {
      get: handler.get,
      set(callback) {
        handler.set.call(this, (event) => {
          const message = JSON.parse(event.data);
          if (message.type === "hello") message.version = 1;
          callback(new MessageEvent("message", { data: JSON.stringify(message) }));
        });
      }
    });
  }
  if (MODE === "motion") {
    const handler = Object.getOwnPropertyDescriptor(WebSocket.prototype, "onmessage");
    Object.defineProperty(WebSocket.prototype, "onmessage", {
      get: handler.get,
      set(callback) {
        feed.send = (snapshot) => callback(new MessageEvent("message", { data: JSON.stringify(snapshot) }));
        handler.set.call(this, (event) => {
          const message = JSON.parse(event.data);
          if (message.type === "snapshot") {
            if (feed.frozen) return;
            feed.snapshot = message;
          }
          callback(event);
        });
      }
    });
  }
  const send = (kind, body) => fetch("http://127.0.0.1:__REPORT__/" + kind, { method: "POST", mode: "no-cors", body: JSON.stringify(body) });
  const rep = (name, ok, detail = "") => send("report", { name, ok: !!ok, detail: ok ? "" : String(detail) });
  const errors = [];
  addEventListener("error", (e) => errors.push(`${e.message} @${e.lineno}`));
  addEventListener("unhandledrejection", (e) => errors.push(String(e.reason)));
  // A panic in the app reports itself here first, with the reason.
  const consoleError = console.error.bind(console);
  console.error = (...args) => { errors.push(args.map(String).join(" ").split("\n").filter((l) => !/(core|std|reactive_graph|console_error_panic_hook|wasm_bindgen|js_sys)\[|__wbg|^\s*$/.test(l)).join(" | ").slice(0, 2000)); consoleError(...args); };
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  const $ = (s, root = document) => root.querySelector(s);
  const $$ = (s, root = document) => [...root.querySelectorAll(s)];
  // Waits until `test()` is truthy, for at most `ms`. Returns its last value.
  const until = async (test, ms = 6000) => {
    const end = performance.now() + ms;
    // The app builds the page, so what is tested may not exist yet.
    const tryTest = () => { try { return test(); } catch (e) { return undefined; } };
    let value = tryTest();
    while (!value && performance.now() < end) { await wait(50); value = tryTest(); }
    return value;
  };
  const sample = (ms, read) => new Promise((resolve) => {
    const out = [], start = performance.now();
    const step = (now) => { out.push(read()); now - start < ms ? requestAnimationFrame(step) : resolve(out); };
    requestAnimationFrame(step);
  });
  const go = async (hash) => { location.hash = hash; await wait(500); };
  const type = (input, value) => { input.value = value; input.dispatchEvent(new Event("change", { bubbles: true })); };
  const row = (list, text) => $$(`#${list} .item`).find((item) => item.textContent.includes(text));
  const bar = () => $("#apply");
  const barText = () => (bar().hidden ? "" : bar().textContent);
  const login = async () => {
    await until(() => !$("#gate").hidden || !$("#shell").hidden);
    if (!$("#gate").hidden) {
      $("#gate-password").value = "correct horse battery";
      $("#gate-submit").click();
    }
    return until(() => !$("#shell").hidden && /home|Nobody/.test($("#headline").textContent), 12000);
  };

  const main = async () => {
    const start = __START__;
    if (MODE === "version") {
      await login();
      const said = await until(() => /different versions/.test($("#toast-text").textContent), 8000);
      await rep("a page that already reloaded for another version stays, and says why", said && !$("#shell").hidden, $("#toast-text").textContent);
      await send("done", {});
      return;
    }
    if (MODE === "motion") {
      await login();
      await until(() => feed.snapshot);
      feed.frozen = true;
      const snapshot = structuredClone(feed.snapshot);
      // Five devices in use, and one more that joins later.
      snapshot.devices = snapshot.devices.slice(0, 6).map(device => ({ ...device, online: true, down: 0, up: 0 }));
      const busy = snapshot.devices.slice(0, 5), spare = snapshot.devices[5];
      const rank = () => busy.forEach((device, i) => device.down = (5 - i) * 100000);
      const inject = () => feed.send(snapshot);
      const rows = () => $$("#talkers > [data-device]");
      const rowOf = (device) => $(`#talkers > [data-device="${device.mac}"]`);
      const top = (el) => el.getBoundingClientRect().top;
      const rising = (el) => el.getAnimations().some(a => a.animationName === "rise");
      // Whether a sampled position lies properly between two others.
      const between = (y, from, to) => Math.abs(y - from) > 5 && Math.abs(y - to) > 5 && (y - from) * (y - to) < 0;
      const positions = () => Object.fromEntries(rows().map(el => [el.dataset.device, top(el)]));
      await rep("the demo knows enough devices for the motion checks", !!spare, snapshot.devices.length);
      rank();
      inject();
      await wait(1500);
      const original = new Map(rows().map(el => [el.dataset.device, el]));
      const first = busy[0].mac;
      const before = positions();
      busy.reverse();
      rank();
      inject();
      const frames = await sample(700, positions);
      const after = positions();
      await rep("ranking changes preserve every row DOM node", rows().length === 5 && rows().every(el => original.get(el.dataset.device) === el));
      await rep("ranking actually changes", Math.abs(after[first] - before[first]) > 100, JSON.stringify({before, after}));
      const path = frames.map(frame => frame[first]);
      await rep("ranked rows travel through intermediate positions", path.some(y => between(y, before[first], after[first])), JSON.stringify(path));
      await rep("ranked rows start from where they were", Math.abs(path[0] - before[first]) < 40, JSON.stringify(path.slice(0, 3)));
      await rep("reordering does not replay entrance animation", !rows().some(rising));
      // Interrupt several running springs: old callbacks must not accumulate
      // or advance a later transition multiple times per frame.
      for (let round = 0; round < 4; round++) {
        busy.reverse();
        rank();
        inject();
        await wait(90);
      }
      await wait(900);
      await rep("interrupted reorders retain rows and settle in rank order",
        rows().every((el, i) => original.get(el.dataset.device) === el && el.dataset.device === busy[i].mac && !el.style.translate));
      busy.forEach(device => device.down = 0);
      inject();
      const changing = await sample(700, () => original.get(first).querySelector(".rate").textContent);
      await rep("rate changes interpolate", new Set(changing).size > 3, JSON.stringify(changing));
      await rep("idle devices linger", rows().length === 5);

      // A device joining a full list animates in and pushes the rest down;
      // the one it replaces fades out rather than vanishing.
      const pushed = rows()[0], pushedFrom = top(pushed), replaced = rows()[4];
      spare.down = 900000;
      inject();
      const joining = await sample(600, () => ({
        y: top(pushed),
        joined: !!rowOf(spare) && rising(rowOf(spare)),
        others: rows().some(el => el !== rowOf(spare) && rising(el)),
        fade: replaced.isConnected ? +getComputedStyle(replaced).opacity : -1,
      }));
      await rep("a device joining the list animates in", rows()[0] === rowOf(spare) && joining.some(f => f.joined));
      await rep("only the joining row plays the entrance", !joining.some(f => f.others));
      await rep("rows under a joining device glide down", top(pushed) - pushedFrom > 50 && joining.some(f => between(f.y, pushedFrom, top(pushed))), JSON.stringify(joining.map(f => f.y)));
      await rep("a device replaced in the list fades out", joining.some(f => f.fade > 0.02 && f.fade < 0.98) && !replaced.isConnected && rows().length === 5, JSON.stringify(joining.map(f => f.fade)));

      // A device that goes away fades where it is; then the rest close up.
      const gone = rows()[1], goneTop = top(gone), under = rows()[2], underTop = top(under);
      snapshot.devices.find(device => device.mac === gone.dataset.device).online = false;
      inject();
      const exit = await sample(180, () => ({ fade: +getComputedStyle(gone).opacity, y: top(gone), leaving: gone.classList.contains("leaving"), under: top(under) }));
      await rep("a device that goes away fades out where it was",
        exit.some(f => f.leaving) && exit.some(f => f.fade > 0.02 && f.fade < 0.98) && exit.every(f => Math.abs(f.y - goneTop) < 12 && Math.abs(f.under - underTop) < 1), JSON.stringify(exit));
      const closing = await sample(700, () => top(under));
      await rep("it is removed once it has faded", !gone.isConnected);
      await rep("the rows under it then close up smoothly", Math.abs(top(under) - goneTop) < 2 && closing.some(y => between(y, underTop, goneTop)), JSON.stringify(closing));

      // The data budget's bar follows the figure with a spring, and only a spring.
      const fill = () => $("#budget-widget-bar");
      const scale = () => 1 + parseFloat(/translateX\((-?[\d.]+)%\)/.exec(fill().style.transform)[1]) / 100;
      snapshot.budget.used = Math.round(snapshot.budget.allowance * 0.2);
      inject();
      await wait(1200);
      const budgetFrom = scale();
      snapshot.budget.used = Math.round(snapshot.budget.allowance * 0.7);
      inject();
      const filling = await sample(700, scale);
      await wait(800);
      await rep("the data budget bar travels to the new figure", Math.abs(budgetFrom - 0.2) < 0.01 && Math.abs(scale() - 0.7) < 0.01
        && filling.some(v => v > budgetFrom + 0.05 && v < 0.65), JSON.stringify(filling));
      await rep("the data budget bar has no CSS transition of its own", getComputedStyle(fill()).transitionDuration === "0s", getComputedStyle(fill()).transitionDuration);

      // Widgets: a moved widget slides to its new place and stays visible.
      $("#customize").click();
      await wait(900);
      const slots = () => $$("#widgets-grid > [data-widget]");
      const order = () => slots().map(el => el.dataset.widget).join(" ");
      const at = (el) => { const box = el.getBoundingClientRect(); return box.left + box.top; };
      const visible = (slot) => +getComputedStyle($(".panel", slot) || slot).opacity;
      const [later, earlier] = [slots()[1], slots()[2]], laterFrom = at(later);
      $$("button", later).find(button => button.textContent.includes("Move →")).click();
      const sliding = await sample(700, () => ({ at: at(later), visible: Math.min(visible(later), visible(earlier)) }));
      await rep("moving a widget swaps it with the next one", slots()[1] === earlier && slots()[2] === later, order());
      await rep("a moved widget slides to its new place", sliding.some(f => between(f.at, laterFrom, at(later))), JSON.stringify(sliding.map(f => f.at)));
      await rep("moved widgets do not fade back in", sliding.every(f => f.visible > 0.99), JSON.stringify(sliding.map(f => f.visible)));
      // Dragging: holding a widget over the far half of another takes its place.
      const drag = (type, el, x = 0, y = 0) => el.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, clientX: x, clientY: y }));
      const [held, over] = [slots()[1], slots()[2]], box = over.getBoundingClientRect();
      drag("dragstart", held);
      drag("dragover", over, box.left + box.width * 0.75, box.top + box.height / 2);
      await wait(700);
      drag("drop", over);
      await rep("dragging a widget over another takes its place", slots()[1] === over && slots()[2] === held, order());

      // Leave the page while a row is still fading out.
      snapshot.devices.find(device => device.mac === rows()[1].dataset.device).online = false;
      inject();
      await wait(60);
      await go("devices");
      await wait(300);
      const listed = () => $$("#dev-list > [data-device]");
      const kept = new Map(listed().map(el => [el.dataset.device, el]));
      const mover = snapshot.devices.splice(3, 1)[0];
      snapshot.devices.unshift(mover);
      const moverRow = kept.get(mover.mac), moverFrom = top(moverRow);
      inject();
      const moving = await sample(600, () => ({ y: top(moverRow), rising: listed().some(rising) }));
      await rep("device list rows keep their DOM node when the order changes", listed()[0] === moverRow && listed().every(el => kept.get(el.dataset.device) === el));
      await rep("device list rows travel to their new place", moving.some(f => between(f.y, moverFrom, top(moverRow))), JSON.stringify(moving.map(f => f.y)));
      await rep("device list rows do not replay their entrance when moved", !moving.some(f => f.rising));
      await go("overview");
      inject();
      await wait(400);
      await rep("navigation disposes animation callbacks", errors.length === 0, errors.join("; "));
      await send("done", {});
      return;
    }
    if (MODE !== "tour") {
      // One page, for its screenshot.
      if (!start) { await send("done", {}); return; }
      await login();
      if (MODE.startsWith("night")) $('.theme[data-theme="th-night"]').click();
      await go(MODE.replace(/^night-/, "").replace(/-(\d+)$/, ""));
      if (location.hash.startsWith("#device/")) {}
      await wait(2600);
      await rep(`${MODE}: no errors`, errors.length === 0, errors.join("; "));
      await send("done", {});
      return;
    }

    // ---- The tour --------------------------------------------------------
    await until(() => !$("#gate").hidden);
    await rep("first run asks for a password", $("#gate-title").textContent === "Set a password." && $("#shell").hidden, $("#gate-title").textContent);
    await rep("the gate speaks of a router", /router/.test($("#gate-text").textContent), $("#gate-text").textContent);
    const ready = await login();
    await rep("after login the overview tells the story", ready, $("#headline").textContent);
    await rep("the demo is marked as simulated", !$("#demo").hidden);

    // The mascot: Material Mascot, painted by its own crate, alive.
    const canvas = $("#mascot canvas");
    const pixels = () => canvas.getContext("2d").getImageData(0, 0, canvas.width, canvas.height).data;
    const print = () => { const d = pixels(); let h = 0; for (let i = 0; i < d.length; i += 97) h = (h * 31 + d[i]) | 0; return h; };
    const covered = () => { const d = pixels(); let n = 0; for (let i = 3; i < d.length; i += 4) n += d[i] > 200; return n / (d.length / 4); };
    const share = canvas ? covered() : 0;
    await rep("the mascot is painted: a body that fills much of its canvas", canvas && share > 0.25 && share < 0.9, share);
    const at = canvas ? (canvas.width * (canvas.height >> 1) + (canvas.width >> 2)) * 4 : 0;
    const body = canvas ? [...pixels().slice(at, at + 3)].join(",") : "";
    await rep("in the theme's colour", body === "41,82,232", body);
    const frames = new Set(await sample(2500, print));
    await rep("it moves while idle", frames.size > 3, frames.size);
    const calm = print();
    $("#mascot").click();
    await wait(700);
    await rep("poking it changes its face", print() !== calm);
    await rep("live figures arrive", await until(() => parseFloat($("#down-num").textContent) > 0 && parseFloat($("#dev-num").textContent) >= 7), $("#down-num").textContent + " / " + $("#dev-num").textContent);
    const bars = await sample(700, () => $("#eq span:last-child").style.transform);
    await rep("the speed bars are drawn", $$("#eq span").length === 14 && /scaleY/.test(bars[0]));
    await rep("the busiest devices are listed with bars", await until(() => $$("#talkers .item").length >= 3 && /Mb\/s|kb\/s/.test($("#talkers").textContent)), $("#talkers").textContent.slice(0, 120));
    await rep("connections show each part of the router", /Internet/.test($("#links").textContent) && /Home network/.test($("#links").textContent) && /VPN/.test($("#links").textContent), $("#links").textContent.slice(0, 200));
    await rep("the latency figure is filled", await until(() => parseFloat($("#lat-num").textContent) > 0, 9000), $("#lat-num").textContent);

    // A new device joins a little after start, and the page says so.
    const joined = await until(() => $$("#alerts .alert").find((a) => /espressif-3fa2/.test(a.textContent)), 40000);
    await rep("a new device raises an alert with actions", joined && /Block/.test(joined.textContent) && /Look at it/.test(joined.textContent), $("#alerts").textContent);
    await rep("alerts sit in the page and cover nothing", getComputedStyle($("#alerts")).position === "static" && $("#alerts").getBoundingClientRect().bottom <= $(".hero").getBoundingClientRect().top, getComputedStyle($("#alerts")).position);
    joined && joined.querySelector('[data-act="dismiss"]').click();
    await rep("an alert can be dismissed", await until(() => $("#alerts").hidden), $("#alerts").textContent);
    await wait(5000);
    await rep("and it stays away", $("#alerts").hidden, $("#alerts").textContent);
    await rep("and an event with the mascot's face", await until(() => /joined the network/.test($("#events-recent").textContent) && $$("#events-recent canvas[data-painted]").length > 0), $("#events-recent").textContent.slice(0, 160));

    // Devices: filter, search, block.
    await go("devices");
    await rep("the device list is filled", $$("#dev-list .item").length >= 9, $$("#dev-list .item").length);
    $$("#dev-filters .filter").find((f) => /^Cable/.test(f.textContent)).click();
    await wait(200);
    await rep("a filter narrows the list", $$("#dev-list .item").length === 3, $$("#dev-list .item").length);
    $$("#dev-filters .filter").find((f) => /^All/.test(f.textContent)).click();
    $("#dev-search").value = "lg";
    $("#dev-search").dispatchEvent(new Event("input", { bubbles: true }));
    await wait(200);
    await rep("search finds a device by its maker", $$("#dev-list .item").length === 1 && /lgwebostv/.test($("#dev-list").textContent), $("#dev-list").textContent.slice(0, 100));
    $("#dev-search").value = "";
    $("#dev-search").dispatchEvent(new Event("input", { bubbles: true }));
    await wait(200);

    await rep("nothing is waiting at first", bar().hidden);
    $(".switch", row("dev-list", "lgwebostv")).click();
    await rep("blocking a device waits in the bar instead of happening", await until(() => /1 change is not applied yet/.test(barText())), barText());
    await rep("the row shows it as blocked", /Blocked/.test(row("dev-list", "lgwebostv").textContent));
    const lift = await sample(500, () => parseFloat(bar().style.opacity || "0"));
    await rep("the bar springs in", Math.max(...lift) > 0.95, lift.slice(-3).join(" "));

    // Review, apply, and the minute to keep it.
    $('[data-act="review"]').click();
    await wait(300);
    await rep("review lists the change in words", $("#sheet").open && /lgwebostv: internet blocked/.test($("#sheet-body").textContent), $("#sheet-body").textContent);
    $("#sheet-cancel").click();
    await wait(200);
    $('[data-act="apply"]').click();
    const counting = await until(() => /Keep these settings\? Going back in \d+ s/.test(barText()));
    await rep("apply starts the countdown", counting, barText());
    const first = parseInt(/in (\d+) s/.exec(barText())[1], 10);
    await wait(2200);
    const later = parseInt(/in (\d+) s/.exec(barText())[1], 10);
    await rep("the countdown runs", later < first && later >= first - 4, `${first} -> ${later}`);
    await rep("the story asks to keep them", location.hash !== "#overview" || /Keep the new settings/.test($("#headline").textContent));
    $('[data-act="keep"]').click();
    await rep("keep clears the bar", await until(() => bar().hidden || barText() === "", 4000), barText());

    // The device's own page.
    row("dev-list", "lgwebostv").querySelector("a.grow").click();
    await wait(600);
    await rep("a device has its own page", location.hash.startsWith("#device/") && $("#device-hero h1").textContent === "lgwebostv", $("#device-hero").textContent);
    await rep("its rules reflect the block", $('#device-rules [data-act="toggle-block"]').getAttribute("aria-checked") === "false");
    await rep("its details are listed", /Hardware address/.test($("#device-facts").textContent) && /LG Electronics/.test($("#device-facts").textContent), $("#device-facts").textContent);
    $('[data-act="rename"]').click();
    await wait(300);
    $("#sheet-input").value = "Living-room TV";
    $("#sheet-ok").click();
    await rep("renaming takes effect at once, without apply", await until(() => $("#device-hero h1").textContent === "Living-room TV") && bar().hidden, $("#device-hero h1").textContent);
    $('#device-rules [data-act="toggle-bedtime"]').click();
    await rep("a bedtime is a change to apply", await until(() => /1 change is/.test(barText())), barText());
    $('[data-act="discard"]').click();
    await rep("discard drops it", await until(() => bar().hidden || barText() === ""), barText());

    // Firewall.
    await go("firewall");
    await rep("forwards are listed by device name", $$("#forwards .item").length === 2 && /home ?server/i.test($("#forwards").textContent), $("#forwards").textContent.slice(0, 200));
    await rep("built-in and own rules are listed", /Internet to router/.test($("#rules").textContent) && /Door camera stays home/.test($("#rules").textContent), $("#rules").textContent.slice(0, 200));
    $('[data-act="add-forward"]').click();
    await wait(300);
    $("#f-name").value = "Jellyfin";
    $("#f-port").value = "8096";
    $("#f-to").value = "192.168.1.10";
    $("#sheet-ok").click();
    await rep("a new forward is listed as not applied yet", await until(() => /Jellyfin/.test($("#forwards").textContent) && /Not applied yet/.test(row("forwards", "Jellyfin").textContent)), $("#forwards").textContent.slice(0, 300));
    await rep("open ports are counted", $("#fw-open").textContent === "4", $("#fw-open").textContent);
    $('[data-act="add-forward"]').click();
    await wait(300);
    $("#f-name").value = "Clash";
    $("#f-port").value = "8096";
    $("#f-to").value = "192.168.1.20";
    $("#sheet-ok").click();
    await rep("a clashing forward is refused with the reason", await until(() => /already forwarded/.test($("#toast-text").textContent)) && !/Clash/.test($("#forwards").textContent), $("#toast-text").textContent);
    $('[data-act="show-file"][data-file="nftables"]').click();
    await rep("the firewall file can be read", await until(() => $("#sheet").open && /table inet beacon/.test($("#sheet-body").textContent)), $("#sheet-body").textContent.slice(0, 120));
    $("#sheet-ok").click();
    await wait(200);

    // Settings: a bound field, a choice, a toggle.
    await go("settings/internet");
    await rep("the rail marks Settings and the list marks Internet", $('.rail .nav[data-nav="settings"]').classList.contains("on")
      && $('#subnav a[href="#settings/internet"]').getAttribute("aria-current") === "page");
    const mtu = $('[data-path="wan.mtu"]');
    await rep("settings show the draft's values", mtu && mtu.value === "1500" && $('[data-path="wan.iface"]').value === "enp1s0", mtu && mtu.value);
    type(mtu, "1492");
    await rep("editing a field adds a change", await until(() => /2 changes are/.test(barText())), barText());
    type($('[data-path="wan.mtu"]'), "12");
    await rep("an impossible value is refused and put back", await until(() => /between 576 and 9000/.test($("#toast-text").textContent)) && await until(() => $('[data-path="wan.mtu"]').value === "1492"), $("#toast-text").textContent + " / " + $('[data-path="wan.mtu"]').value);
    $('[data-set="wan.mode"][data-value="static"]').click();
    await rep("choosing a fixed address asks for it first", await until(() => $("#sheet").open && $("#conn-address")), $("#sheet-body").textContent);
    $("#conn-address").value = "203.0.113.7/24";
    $("#conn-gateway").value = "203.0.113.1";
    $("#sheet-ok").click();
    await rep("then shows its fields, filled in", await until(() => $('[data-path="wan.address"]') && $('[data-path="wan.address"]').value === "203.0.113.7/24"), ($('[data-path="wan.address"]') ? $('[data-path="wan.address"]').value : "no field") + " | " + $("#toast-text").textContent);
    // Typing in one field and moving to the next keeps the focus there.
    const gateway = $('[data-path="wan.gateway"]');
    $('[data-path="wan.address"]').focus();
    $('[data-path="wan.address"]').value = "203.0.113.9/24";
    gateway.focus();
    $('[data-path="wan.address"]').dispatchEvent(new Event("change", { bubbles: true }));
    await wait(500);
    await rep("a redraw keeps the focus where the person moved it", document.activeElement && document.activeElement.getAttribute("data-path") === "wan.gateway" && $('[data-path="wan.address"]').value === "203.0.113.9/24", document.activeElement && document.activeElement.outerHTML.slice(0, 80));
    $('[data-set="wan.mode"][data-value="dhcp"]').click();
    await wait(300);

    await go("settings/wifi");
    await rep("Wi-Fi settings are bound", $('[data-path="wifi.ssid"]').value === "Home" && $('[data-path="wifi.channel"]').value === "36");
    await rep("the channel list is the 5 GHz one", $$('[data-path="wifi.channel"] option').length === 8);
    type($('[data-path="wifi.band"]'), "g2");
    await rep("changing the band moves to a channel and width that fit", await until(() => $('[data-path="wifi.channel"]').value === "6" && $('[data-path="wifi.width"]').value === "20" && $$('[data-path="wifi.channel"] option').length === 13), $('[data-path="wifi.channel"]').value);
    type($('[data-path="wifi.band"]'), "g5");
    await until(() => $('[data-path="wifi.channel"]').value === "36");

    await go("settings/vpn");
    await rep("VPN devices are listed with their state", $$("#settings-body .list .item").length === 2 && /connected from 198\.51\.100\.80/.test($("#settings-body").textContent), $("#settings-body").textContent.slice(0, 300));
    $('[data-act="add-peer"]').click();
    await wait(300);
    $("#sheet-input").value = "Tablet";
    $("#sheet-ok").click();
    const qr = await until(() => $("#sheet").open && $("#sheet-body .qr svg"), 5000);
    await rep("adding a VPN device shows a QR code and its file", qr && /\[Interface\]/.test($("#sheet-body").textContent) && /Endpoint = myhome\.example\.org:51820/.test($("#sheet-body").textContent), $("#sheet-body").textContent.slice(0, 200));
    await rep("the file carries a key, shown this once", /PrivateKey = [A-Za-z0-9+\/]{43}=/.test($("#sheet-body").textContent));
    $("#sheet-ok").click();
    await rep("the device is in the list, waiting to be applied", await until(() => /Tablet/.test($("#settings-body").textContent) && /5 changes are/.test(barText())), barText());

    await go("settings/diagnostics");
    $('[data-act="diagnose"][data-probe="ping"]').click();
    await rep("a ping runs as a job with its output", await until(() => /Ping 1\.1\.1\.1/.test($("#jobs").textContent) && /Done/.test($("#jobs").textContent), 8000), $("#jobs").textContent.slice(0, 200));
    await rep("the programs Beacon uses are listed", /nft/.test($("#settings-body").textContent) && /Installed/.test($("#settings-body").textContent));

    await go("settings/system");
    await rep("the page shows which Beacon this is", await until(() => /^\d+\.\d+\.\d+$/.test($("#beacon-version").textContent)), $("#settings-body").textContent.slice(0, 200));
    $('[data-act="check-release"]').click();
    await rep("looking for a new version says how it went, and there is nothing to install", await until(() => /demo does not look/.test($("#release-text").textContent))
      && !$('[data-act="install-release"]'), $("#release-text").textContent);

    // Keeping makes a version to go back to.
    $('[data-act="apply"]').click();
    await until(() => /Keep these settings/.test(barText()));
    $('[data-act="keep"]').click();
    await until(() => bar().hidden || barText() === "");
    await go("settings/backup");
    await rep("kept changes are listed as earlier versions", await until(() => $$('#settings-body [data-act="restore"]').length >= 2), $("#settings-body").textContent.slice(-300));
    await rep("a version says what changed", /Port forward added: Jellyfin/.test($("#settings-body").textContent), $("#settings-body").textContent.slice(-300));

    // Without Keep, the change undoes itself.
    await go("settings/internet");
    $('[data-toggle="wan.ping"]').click();
    await until(() => /1 change is/.test(barText()));
    $('[data-act="apply"]').click();
    await until(() => /Going back in/.test(barText()));
    const undone = await until(() => /1 change is not applied yet/.test(barText()), 9000);
    await rep("a change nobody keeps is undone when the time is up", undone, barText());
    await rep("and the reason is in the activity", await until(() => /Nobody pressed Keep/.test(document.body.textContent)), $("#toast-text").textContent);
    $('[data-act="discard"]').click();
    await wait(300);

    // The data budget: its widget, its settings, the provider's figure.
    await go("overview");
    await rep("the data budget widget shows the period so far", await until(() => /of 250 GB/.test($("#budget-widget").textContent) && /Renews in \d+ days?/.test($("#budget-widget").textContent)), $("#budget-widget") && $("#budget-widget").textContent);
    await rep("used today says what is left of the period", / left this period/.test($("#today-foot").textContent), $("#today-foot").textContent);
    await go("settings/budget");
    const allowance = $('[data-path="budget.allowance_gb"]');
    await rep("the data budget settings are bound", allowance && allowance.value === "250" && $('[data-path="budget.reset_day"]').value === "1", allowance && allowance.value);
    type(allowance, "300");
    await rep("changing the allowance is a change to apply", await until(() => /1 change is/.test(barText())), barText());
    await rep("this period is shown with Beacon's own count", /Beacon's own count/.test($("#budget-facts").textContent), $("#budget-facts").textContent);
    $("#reading-remaining").value = "100";
    $("#reading-total").value = "300";
    $('[data-act="reading-use"]').click();
    await rep("the provider's figure is used once given", await until(() => /Your provider/.test($("#budget-facts").textContent) && /of 300 GB/.test($("#budget-facts").textContent) && $('[data-act="reading-forget"]')), $("#budget-facts").textContent);
    $('[data-act="reading-forget"]').click();
    await rep("and can be forgotten", await until(() => /Beacon's own count/.test($("#budget-facts").textContent)), $("#budget-facts").textContent);
    $('[data-act="discard"]').click();
    await wait(300);

    // Beacon's own login to the provider: asked for, kept, and then it says how it went.
    $('[data-set="budget.provider.kind"][data-value="we"]').click();
    await rep("choosing a WE login asks for the account first", await until(() => $("#sheet").open && $("#provider-number")), $("#sheet-body").textContent);
    $("#provider-number").value = "0223456789";
    $("#provider-password").value = "not-a-real-secret";
    $("#sheet-ok").click();
    const secret = () => $('[data-path="budget.provider.password"]');
    await rep("then the login is in the draft, its password hidden", await until(() => /3 changes are/.test(barText()) && secret() && secret().type === "password"), barText());
    $('[data-act="apply"]').click();
    await until(() => /Keep these settings/.test(barText()));
    $('[data-act="keep"]').click();
    await until(() => bar().hidden || barText() === "");
    const loginLine = () => $("#provider-login") ? $("#provider-login").textContent : "";
    await rep("the panel says when the provider's figure was read", await until(() => /Read from your provider a moment ago\. Next login around/.test(loginLine())
      && /Your provider/.test($("#budget-facts").textContent), 15000), loginLine());
    $('[data-act="reading-fetch"]').click();
    await rep("fetching again so soon is refused, saying when", await until(() => /try again in 15 minutes/.test($("#toast-text").textContent)), $("#toast-text").textContent);

    // Limits: the house default, and what the budget does when it runs low.
    await go("settings/sharing");
    const speed = () => $('[data-path="qos.up_mbit"]');
    const usual = speed().value;
    type(speed(), "1,000");
    await rep("a line speed that may mean two things is refused", await until(() => /such as 21 or 2\.8/.test($("#toast-text").textContent) && speed().value === usual), speed().value);
    type(speed(), "2,8");
    await rep("a line speed takes decimals, also after a comma", await until(() => /1 change is/.test(barText()) && speed().value === "2.8"), `${speed().value}, ${barText()}`);
    type(speed(), usual);
    await rep("and can be put back", await until(() => !/change is/.test(barText())), barText());
    type($('[data-path="qos.default_limit_mbit"]'), "20");
    await rep("a house default limit is a change to apply", await until(() => /1 change is/.test(barText())), barText());
    await go("settings/budget");
    $('[data-set="budget.action"][data-value="slow"]').click();
    await rep("slowing devices asks which", await until(() => $('[data-set="budget.everyone"][data-value="true"]') && $('[data-path="budget.slow_mbit"]').value === "2"));
    $('[data-set="budget.everyone"][data-value="true"]').click();
    await rep("every device can be chosen for slowing", await until(() => $('[data-set="budget.everyone"][data-value="true"]').getAttribute("aria-pressed") === "true" && /3 changes are/.test(barText())), barText());
    $('[data-set="budget.action"][data-value="block"]').click();
    await rep("choosing to cut devices off is only ever for chosen devices", await until(() => $('[data-set="budget.action"][data-value="block"]').getAttribute("aria-pressed") === "true"
      && /2 changes are/.test(barText()) && !/never for every device/.test($("#toast-text").textContent)), barText() + " | " + $("#toast-text").textContent);
    await go("device/a8:23:fe:91:0c:5e");
    $('[data-act="limit"]').click();
    await wait(300);
    $("#limit-kind").value = "custom";
    $("#limit-down").value = "10";
    $("#sheet-ok").click();
    await rep("a device gets its own limit, without a reserved address", await until(() => /At most 10 Mb\/s each way/.test($("#device-rules").textContent)), $("#device-rules").textContent.slice(0, 400));
    $('[data-act="toggle-hold"]').click();
    await rep("a device can be chosen to be held back", await until(() => $('[data-act="toggle-hold"]').getAttribute("aria-checked") === "true"));
    $('[data-act="discard"]').click();
    await wait(300);

    // Devices can be ordered by what they used.
    await go("devices");
    $$("#dev-sort .filter").find((f) => /This period/.test(f.textContent)).click();
    await wait(300);
    const sizes = $$("#dev-list .item .rate").map((r) => r.textContent);
    const bytes = sizes.map((t) => parseFloat(t) * 1024 ** ["B", "KB", "MB", "GB"].indexOf(t.split(" ")[1]));
    await rep("the device list orders by use this period, and says how much", sizes.length >= 9 && sizes.every((t) => /^[\d.]+ (B|KB|MB|GB)$/.test(t))
      && bytes.every((b, i) => i === 0 || b <= bytes[i - 1]), sizes.join(", "));
    await go("device/a8:23:fe:91:0c:5e");
    await rep("a device's page shows this period, both ways", /^[\d.]+ (KB|MB|GB) down, [\d.]+ (B|KB|MB|GB) up$/.test($("#device-period-foot").textContent), $("#device-period-foot").textContent);

    // The remote server.
    await go("settings/server");
    const body2 = () => $("#settings-body").textContent;
    const tag2 = () => $("#settings-body .panel").textContent;
    await rep("the remote server starts switched off", $('[data-act="server-use"]').getAttribute("aria-checked") === "false" && /Off/.test(tag2()), body2().slice(0, 200));
    await rep("it shows what each side sees", /Your provider sees/.test($(".way").textContent) && /Websites see/.test($(".way").textContent), $(".way") && $(".way").textContent);
    $('[data-act="server-link"]').click();
    await wait(300);
    $("#server-link").value = "https://example.com/";
    $("#sheet-ok").click();
    await rep("a link of another kind is refused", await until(() => /vless/.test($("#toast-text").textContent)), $("#toast-text").textContent);
    $('[data-act="server-link"]').click();
    await wait(300);
    $("#server-link").value = "trojan://s3cret@198.51.100.9:8443?sni=shop.example.net#Oslo";
    $("#sheet-ok").click();
    await rep("a link fills the details in", await until(() => $('[data-path="tunnel.host"]').value === "198.51.100.9" && $('[data-path="tunnel.password"]') && $('[data-path="tunnel.sni"]').value === "shop.example.net" && $('[data-path="tunnel.port"]').value === "8443"), body2().slice(0, 300));
    $('[data-act="server-kind"][data-value="reality"]').click();
    await until(() => $('[data-path="tunnel.public_key"]'));
    $('[data-act="server-kind"][data-value="websocket"]').click();
    await rep("WebSocket can be known by its key too", await until(() => $('[data-path="tunnel.path"]') && $('[data-path="tunnel.pin"]') && $('[data-path="tunnel.sni"]')), body2().slice(300, 700));
    $('[data-act="server-kind"][data-value="trojan"]').click();
    await rep("Trojan can take any site name, with the server known by its key", await until(() => $('[data-path="tunnel.pin"]') && $('[data-path="tunnel.sni"]') && /any site name/.test(body2())), body2().slice(300, 700));
    $('[data-act="server-setup"]').click();
    await rep("and has its own setup command", await until(() => $("#sheet").open && /sh -s -- --trojan/.test($("#sheet-body").textContent)), $("#sheet-body").textContent);
    $("#sheet-ok").click();
    await wait(200);
    $('[data-act="server-kind"][data-value="ssh_tls"]').click();
    await rep("SSH over TLS asks for a site name and a host key", await until(() => $('[data-path="tunnel.host_key"]') && $('[data-path="tunnel.sni"]') && $('[data-path="tunnel.pin"]') && $('[data-act="server-key"]')), body2().slice(300, 700));
    $('[data-act="server-kind"][data-value="ssh"]').click();
    await rep("each kind asks for its own details", await until(() => $('[data-path="tunnel.host_key"]') && !$('[data-path="tunnel.sni"]') && /carries no UDP/.test(body2())), body2().slice(300, 700));
    type($('[data-path="tunnel.user"]'), "");
    await until(() => $('[data-path="tunnel.user"]').value === "");
    $('[data-act="server-use"]').click();
    await rep("it cannot be switched on half filled in", await until(() => /Fill in/.test($("#toast-text").textContent)) && $('[data-act="server-use"]').getAttribute("aria-checked") === "false", $("#toast-text").textContent);
    $('[data-act="server-kind"][data-value="trojan"]').click();
    await until(() => $('[data-path="tunnel.sni"]'));
    $('[data-act="server-test"]').click();
    await rep("the server can be tested", await until(() => /Oslo answers/.test($("#toast-text").textContent), 12000), $("#toast-text").textContent);
    $('[data-set="tunnel.who"][data-value="chosen"]').click();
    const pick = await until(() => $$('[data-act="server-device"]')[0]);
    pick.click();
    await rep("devices can be chosen", await until(() => $('[data-act="server-device"][aria-checked="true"]') && /1 device/.test($(".way").textContent)), $(".way").textContent);
    $('[data-act="server-use"]').click();
    await until(() => $('[data-act="server-use"]').getAttribute("aria-checked") === "true");
    $('[data-act="show-file"][data-file="tunnel"]').click();
    await rep("the sing-box file hides the password", await until(() => $("#sheet").open && /"trojan"/.test($("#sheet-body").textContent)) && !/s3cret/.test($("#sheet-body").textContent), $("#sheet-body").textContent.slice(0, 200));
    $("#sheet-ok").click();
    $('[data-act="apply"]').click();
    await until(() => /Keep these settings/.test(barText()));
    $('[data-act="keep"]').click();
    await rep("once applied it connects", await until(() => /Connected/.test(tag2()), 15000), tag2().slice(0, 200));
    await go("overview");
    await rep("the overview shows it", await until(() => /Remote server/.test($("#links").textContent)) && /through the remote server/.test($("#status").textContent), $("#status").textContent);

    // Go anywhere, and the dark theme.
    dispatchEvent(new KeyboardEvent("keydown", { key: "k", ctrlKey: true, bubbles: true }));
    await wait(200);
    $("#palette-input").value = "living";
    $("#palette-input").dispatchEvent(new Event("input", { bubbles: true }));
    await wait(200);
    await rep("the palette finds a device by name", $("#palette").open && /Living-room TV/.test($("#palette-list").textContent), $("#palette-list").textContent);
    $("#palette-input").dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    await wait(500);
    await rep("and goes to it", location.hash.startsWith("#device/"));
    $('.theme[data-theme="th-night"]').click();
    await wait(400);
    const dark = getComputedStyle(document.body).backgroundColor;
    await rep("the night theme is dark", document.documentElement.classList.contains("th-night") && dark === "rgb(15, 20, 22)", dark);
    await rep("the choice is remembered", localStorage.getItem("beacon-theme") === "th-night");
    // Every theme's own card colour has to win over the shared defaults.
    const probe = document.createElement("i");
    document.body.append(probe);
    const light = (token) => {
      probe.style.cssText = `transition:none;color:var(${token})`;
      const [r, g, b] = getComputedStyle(probe).color.match(/[\d.]+/g).map((v) => (v / 255 <= 0.03928 ? v / 255 / 12.92 : ((v / 255 + 0.055) / 1.055) ** 2.4));
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    };
    const themes = [...$$(".theme")];
    const weak = themes.length ? [] : ["no theme buttons"];
    for (const button of themes) {
      button.click();
      await wait(100);
      if (!document.documentElement.classList.contains(button.dataset.theme)) weak.push(`${button.dataset.theme} was not applied`);
      for (const text of ["--ink", "--mut", "--faint"]) {
        const [a, b] = [light(text), light("--card")];
        const contrast = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
        if (contrast < 4.5) weak.push(`${button.dataset.theme} ${text} ${contrast.toFixed(2)}`);
      }
    }
    probe.remove();
    await rep("text is readable on cards in every theme", weak.length === 0, weak.join("; "));
    await go("activity");
    await rep("activity is under one heading a day", $$("#events .event-day").length === 1 && $("#events").firstElementChild.classList.contains("event-day"), $$("#events .event-day").length);
    await rep("activity lists what happened", $$("#events .event").length >= 4 && /kept/.test($("#events").textContent), $("#events").textContent.slice(0, 200));
    await go("overview");
    await wait(800);
    await rep("no errors during the tour", errors.length === 0, errors.join("; "));
    await send("done", {});
  };
  main().catch(async (error) => {
    await rep("the probe ran to the end", false, `${error} ${(error && error.stack || "").split("\n")[1] || ""}`);
    await send("done", {});
  });
})();
</script>
"""


def run(mode, size, args, report_port, out):
    Reports.done.clear()
    port = free_port()
    with tempfile.TemporaryDirectory() as tmp:
        web = os.path.join(tmp, "web")
        shutil.copytree(os.path.join(ROOT, "web"), web)
        index = os.path.join(web, "index.html")
        with open(index, encoding="utf-8") as f:
            html = f.read()
        probe = PROBE.replace("__REPORT__", str(report_port)).replace("__MODE__", mode).replace("__START__", "true")
        with open(index, "w", encoding="utf-8") as f:
            f.write(html.replace("</body>", probe + "</body>"))
        env = {**os.environ, "BEACON_CONFIRM_SECS": "6"}
        server = subprocess.Popen(
            [args.beacond, "--demo", "--bind", f"127.0.0.1:{port}", "--web", web, "--data", os.path.join(tmp, "data")],
            stderr=open(os.path.join(out, f"beacond-{mode.replace('/', '-')}-{size[0]}.log"), "w"), env=env,
        )
        try:
            time.sleep(0.5)
            profile = os.path.join(tmp, "profile")
            os.makedirs(profile)
            shot = os.path.join(out, f"net-{mode.replace('/', '-')}-{size[0]}.png")
            subprocess.run(
                [args.firefox, "--headless", "--no-remote", "--profile", profile,
                 f"--window-size={size[0]},{size[1]}", "--screenshot", shot, f"http://127.0.0.1:{port}/"],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=200, check=False,
            )
            return shot if os.path.exists(shot) else None
        finally:
            server.terminate()
            server.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    target = os.environ.get("CARGO_TARGET_DIR", os.path.join(ROOT, "target"))
    parser.add_argument("--beacond", default=os.path.join(target, "debug", "beacond"))
    parser.add_argument("--firefox", default=shutil.which("firefox") or "firefox")
    parser.add_argument("--out", default=os.path.join(tempfile.gettempdir(), "beacon-check"))
    parser.add_argument("--only", help="run just this mode: tour, or a page such as overview or settings/wifi")
    args = parser.parse_args()
    if not os.path.exists(args.beacond):
        sys.exit(f"check-net-web: {args.beacond} is missing; run cargo build -p beacond, or pass --beacond")
    if not os.path.exists(os.path.join(ROOT, "web", "pkg", "beacon_web.js")):
        sys.exit("check-net-web: web/pkg is missing; run sh scripts/build-web.sh")
    os.makedirs(args.out, exist_ok=True)

    report_port = free_port()
    reports = http.server.ThreadingHTTPServer(("127.0.0.1", report_port), Reports)
    threading.Thread(target=reports.serve_forever, daemon=True).start()

    plan = [
        ("motion", (1360, 1500)),
        ("version", (1360, 900)),
        ("tour", (1360, 1240)),
        ("overview", (1360, 1500)),
        ("night-overview", (1360, 1500)),
        ("overview-400", (400, 900)),
        ("devices", (1360, 1100)),
        ("device/a8:23:fe:91:0c:5e", (1360, 1100)),
        ("firewall", (1360, 1300)),
        ("settings/home", (1360, 1400)),
        ("settings/internet", (1360, 1000)),
        ("settings/wifi", (1360, 1300)),
        ("night-settings/dns", (1360, 1500)),
        ("settings/vpn", (1360, 1000)),
        ("settings/server", (1360, 1900)),
        ("night-settings/server-400", (400, 900)),
        ("devices-400", (400, 900)),
        ("settings/budget", (1360, 1300)),
        ("settings/backup", (1360, 1000)),
        ("settings/system", (1360, 1200)),
    ]
    shots = [run(mode, size, args, report_port, args.out) for mode, size in plan if args.only in (None, mode)]
    failed = 0
    for r in Reports.results:
        failed += not r["ok"]
        print(("ok    " if r["ok"] else "FAIL  ") + r["name"] + (f"  [{r['detail']}]" if r["detail"] else ""))
    if not Reports.results:
        print("FAIL  the probe never reported; the page may not have loaded")
        failed += 1
    for shot in shots:
        print("screenshot", shot or "missing")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
