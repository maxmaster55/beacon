# Working on Beacon

Notes for whoever maintains this repository, agent or person. The README
says what Beacon is; this says how to change it without breaking it.

## Build, check, deploy

```sh
sh scripts/build-web.sh                           # frontend -> web/pkg (about a minute)
cargo test                                        # unit tests, all crates
cargo build -p beacond                            # the check scripts run target/debug/beacond
python3 scripts/check-net-rules.py                # the rules, with real traffic in namespaces
python3 scripts/check-shared-subnet.py            # the same, for a modem on the home subnet
python3 scripts/check-net-server.py               # beacond over the socket, and after a restart
python3 scripts/check-net-web.py --only motion    # list and widget motion, headless Firefox
python3 scripts/check-net-web.py                  # every page: the tour, then screenshots
sh scripts/deploy-web.sh                          # copy the page to the running router
```

- `deploy-web.sh` reads its destination from `.deploy` (one line,
  `user@host:/folder`, not committed). It copies only the page, so
  `beacond` keeps running. A change to `crates/beacond`, `crates/kit` or
  the messages in `crates/proto` needs the server rebuilt and restarted on
  the router as well. Bump `net::VERSION` when a message changes shape:
  an open page whose version differs reloads itself, once.
- Never edit the `?v=dev` in `web/index.html`. The deploy script replaces
  it with a hash of the files, which is what makes browsers fetch them.
- Commit and push to `origin/main` when a change is done and checked.

## Motion

Everything that moves goes through `crates/web/src/motion.rs`. Reuse it;
do not add a second way to animate.

| Need | Use |
| --- | --- |
| A number, bar or meter that changes | `Spring::follow` and render the spring's value |
| A keyed list whose rows change order | `FlipGroup::watch(container_id, key_attr)`, called once |
| Rows that fade out when dropped | `Presence`, with `class:leaving` on the row |
| Something drawn every frame | `add_ticker` |

Rules that the motion check enforces:

- **A row is one DOM node per key.** Render lists with a keyed `<For>` and
  put the key in an attribute (`data-device`, `data-widget`). Rows are
  moved, never rebuilt, so their springs and state survive a reorder.
- **Entrance and exit happen once.** A row plays the CSS entrance (`rise`
  on `.item`) when it joins the list and fades (`.item.leaving`) when it
  is dropped. A change of order is only ever movement.
- **Do not measure before a change and animate after it.** `FlipGroup`
  watches the container with a `MutationObserver` and animates whatever
  moved, before the browser paints. Code that changes a list just changes
  the list.
- **A property driven by a spring has no CSS transition.** Two easings on
  one property lag, and the transition is lost when the row is moved.
- The browser restarts CSS animations inside a node that is moved in the
  DOM. `FlipGroup` puts them back at their end; anything that moves nodes
  without it will replay entrances.

`scripts/check-net-web.py --only motion` feeds the page chosen snapshots
and samples positions and opacity every frame. When motion changes, add
the case there first and watch it fail.

## Conventions

- Comments and UI text are plain sentences that say what a thing is for.
- The frontend is not `rustfmt` default (its lines run to about 120 columns), except
  `crates/web/src/motion.rs` and `motion/`, which are.
  Do not run `rustfmt` over a whole crate.
- New `web-sys` types need their feature in `crates/web/Cargo.toml`. An
  API that web-sys keeps behind its unstable flag gets a small `extern`
  block instead (see `Animatable` in `motion/list.rs`).
- The check scripts need only `python3` and Firefox. They start
  `beacond --demo`, so they never touch a real network.
