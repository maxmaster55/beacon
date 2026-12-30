//! The app's state, as signals, and what changes it.
//!
//! Two kinds of state come from `beacond`: the [`Snapshot`] of what the
//! network is doing, and the [`Staged`] settings (applied, draft, changes).
//! The draft is edited here and sent whole after every change; the server
//! either takes it and reports back, or refuses it with a reason, and then
//! the page goes back to the server's draft.

use std::collections::VecDeque;
use std::time::Duration;

use beacon_proto::net::{
    ClientMsg, Config, Device, HistoryPoint, Lookup, Release, Revision, ServerMsg, Snapshot, Staged, Tool,
};
use beacon_proto::{Event as LogEvent, Job, JobState, Level, Range};
use leptos::prelude::*;

use crate::mascot::{self, Mood};
use crate::route::Route;
use crate::ui::sheet::Sheet;
use crate::ui::toast::Toast;
use crate::{net, session};

/// Events kept, for the Activity page; the overview shows the newest few.
const KEPT_EVENTS: usize = 60;
/// How long a finished job stays before it leaves on its own.
const JOB_LINGER: Duration = Duration::from_secs(6);
/// How long the connection may be gone before the page says so.
const AWAY_AFTER: Duration = Duration::from_secs(3);
/// The protocol version this page last reloaded itself for, in session
/// storage, so that a page and server that still differ after a reload do
/// not reload for ever.
const RELOADED_KEY: &str = "beacon-reloaded-for";
/// Ask for fresh history this often while the overview is open, and sooner
/// while there is not yet enough to draw.
const HISTORY_EVERY_MS: f64 = 30_000.0;
const HISTORY_FIRST_MS: f64 = 10_000.0;

/// What the page shows as a whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Asking the server who we are.
    Booting,
    /// The login screen, or the first-run one that sets the password.
    Gate { setup: bool, needs_code: bool },
    App,
}

#[derive(Clone, Copy)]
pub struct Store {
    pub phase: RwSignal<Phase>,
    pub online: RwSignal<bool>,
    pub ever_online: RwSignal<bool>,
    /// Offline for long enough to say so. A phone that wakes up is offline
    /// for a moment, which is not news.
    pub away: RwSignal<bool>,
    /// The first snapshot has arrived, so figures are real.
    pub entered: RwSignal<bool>,
    pub route: RwSignal<Route>,
    pub theme: RwSignal<String>,
    pub snap: RwSignal<Snapshot>,
    pub staged: RwSignal<Staged>,
    /// The draft as edited here; equal to `staged.draft` once the server has it.
    pub draft: RwSignal<Config>,
    pub demo: RwSignal<bool>,
    pub tools: RwSignal<Vec<Tool>>,
    pub notify_url: RwSignal<String>,
    /// Beacon's own version, and what is known of a newer one.
    pub release: RwSignal<Release>,
    pub events: RwSignal<VecDeque<LogEvent>>,
    pub revisions: RwSignal<Vec<Revision>>,
    pub lookups: RwSignal<Vec<Lookup>>,
    pub hist_range: RwSignal<Range>,
    pub history: RwSignal<Vec<HistoryPoint>>,
    hist_asked: StoredValue<f64>,
    pub jobs: RwSignal<Vec<Job>>,
    /// Jobs whose whole output is showing.
    pub jobs_open: RwSignal<Vec<u64>>,
    /// Running jobs put out of sight; one that fails shows again.
    pub jobs_hidden: RwSignal<Vec<u64>>,
    /// Jobs that were over and left the page, or were over before it opened.
    jobs_gone: StoredValue<Vec<u64>>,
    /// Seconds left to keep what was applied, counted down here.
    pub confirm_left: RwSignal<Option<u32>>,
    confirm_timer: StoredValue<Option<IntervalHandle>>,
    pub toast: Toast,
    pub sheet: Sheet,
    pub retries: StoredValue<u32>,
}

thread_local! {
    static STORE: std::cell::OnceCell<Store> = const { std::cell::OnceCell::new() };
}

/// The store, from anywhere: components, event handlers, socket callbacks
/// and timers alike. It lives as long as the page.
pub fn store() -> Store {
    STORE.with(|cell| *cell.get().expect("the store is made before anything uses it"))
}

impl Store {
    /// Makes the store and makes it what [`store`] returns. Call once, at
    /// the root of the app.
    pub fn install(route: RwSignal<Route>, theme: RwSignal<String>) -> Store {
        let store = Store {
            phase: RwSignal::new(Phase::Booting),
            online: RwSignal::new(false),
            ever_online: RwSignal::new(false),
            away: RwSignal::new(false),
            entered: RwSignal::new(false),
            route,
            theme,
            snap: RwSignal::new(Snapshot::default()),
            staged: RwSignal::new(Staged::default()),
            draft: RwSignal::new(Config::default()),
            demo: RwSignal::new(false),
            tools: RwSignal::new(Vec::new()),
            notify_url: RwSignal::new(String::new()),
            release: RwSignal::new(Release::default()),
            events: RwSignal::new(VecDeque::new()),
            revisions: RwSignal::new(Vec::new()),
            lookups: RwSignal::new(Vec::new()),
            hist_range: RwSignal::new(Range::Hour),
            history: RwSignal::new(Vec::new()),
            hist_asked: StoredValue::new(0.0),
            jobs: RwSignal::new(Vec::new()),
            jobs_open: RwSignal::new(Vec::new()),
            jobs_hidden: RwSignal::new(Vec::new()),
            jobs_gone: StoredValue::new(Vec::new()),
            confirm_left: RwSignal::new(None),
            confirm_timer: StoredValue::new(None),
            toast: Toast::new(),
            sheet: Sheet::new(),
            retries: StoredValue::new(0),
        };
        STORE.with(|cell| {
            let _ = cell.set(store);
        });
        store
    }

    // ---- Sending ---------------------------------------------------------

    pub fn send(self, msg: &ClientMsg) -> bool {
        let text = serde_json::to_string(msg).expect("protocol messages serialise");
        net::send(&text)
    }

    /// Sends a command, and says so if there is no connection to send it on.
    pub fn request(self, msg: ClientMsg) {
        if !self.send(&msg) {
            self.say("Not connected, so nothing changed. Try again in a moment.");
        }
    }

    /// Changes the draft here and on the server.
    pub fn edit(self, change: impl FnOnce(&mut Config)) {
        let mut draft = self.draft.get_untracked();
        change(&mut draft);
        self.set_draft(draft);
    }

    pub fn set_draft(self, draft: Config) {
        if self.draft.with_untracked(|current| *current == draft) {
            return;
        }
        self.draft.set(draft.clone());
        let sent = self.send(&ClientMsg::SetDraft {
            config: Box::new(draft),
        });
        if !sent {
            self.say("Not connected, so nothing changed. Try again in a moment.");
            // After the page has shown the change, or what was typed would stay.
            set_timeout(
                move || self.draft.set(self.staged.with_untracked(|staged| staged.draft.clone())),
                Duration::ZERO,
            );
        }
    }

    /// The device with this hardware address, as last reported.
    pub fn device(self, mac: &str) -> Option<Device> {
        self.snap
            .with_untracked(|snap| snap.devices.iter().find(|d| d.mac == mac).cloned())
    }

    /// Puts problems out of sight, on every device that opens Beacon.
    pub fn dismiss_alerts(self, keys: Vec<String>) {
        let only_devices = keys.iter().all(|key| key.starts_with("new:"));
        if !self.send(&ClientMsg::DismissAlerts { keys }) {
            self.say("Not connected, so nothing changed. Try again in a moment.");
        } else if !only_devices {
            self.say("Dismissed. It comes back only if it gets worse or happens again later.");
        }
    }

    pub fn say(self, text: &str) {
        self.toast.say(text);
    }

    // ---- What the server says --------------------------------------------

    pub fn on_message(self, msg: ServerMsg) {
        match msg {
            ServerMsg::Hello {
                version,
                demo,
                events,
                jobs,
                notify_url,
                tools,
                beacon,
            } => {
                if reload_for(version, &beacon) {
                    return;
                }
                self.demo.set(demo);
                self.tools.set(tools);
                self.notify_url.set(notify_url);
                self.events.set(events.into_iter().collect());
                // Those still running, and those that ended while the
                // connection was gone. Older ones were seen and dismissed.
                // By title too: a server that restarted counts from 1 again.
                let known: Vec<(u64, String)> =
                    self.jobs.with_untracked(|jobs| jobs.iter().map(|j| (j.id, j.title.clone())).collect());
                let (here, gone): (Vec<Job>, Vec<Job>) = jobs.into_iter().partition(|j| {
                    j.state == JobState::Running || known.iter().any(|(id, title)| *id == j.id && *title == j.title)
                });
                self.jobs.set(here);
                self.jobs_gone.set_value(gone.into_iter().map(|j| j.id).collect());
                // What was hidden or open is so only for a job that is still
                // here, and a failure is shown.
                let still = |id: &u64, running: bool| {
                    self.jobs.with_untracked(|jobs| {
                        jobs.iter().any(|j| {
                            j.id == *id
                                && (!running || j.state == JobState::Running)
                                && known.iter().any(|(id, title)| *id == j.id && *title == j.title)
                        })
                    })
                };
                self.jobs_hidden.update(|hidden| hidden.retain(|id| still(id, true)));
                self.jobs_open.update(|open| open.retain(|id| still(id, false)));
                for (id, _) in &known {
                    self.leave_soon(*id);
                }
                self.settle_mood();
            }
            ServerMsg::Snapshot(snapshot) => {
                self.snap.set(snapshot);
                self.entered.set(true);
                self.settle_mood();
                self.refresh_history(false);
            }
            ServerMsg::Staged(staged) => {
                if self.draft.with_untracked(|draft| *draft != staged.draft) {
                    self.draft.set(staged.draft.clone());
                }
                self.count_down_from(staged.confirm);
                self.staged.set(staged);
                self.settle_mood();
            }
            ServerMsg::Event(event) => {
                // While new settings wait for Keep, an event is about them
                // (going back, by hand or on time): say it wherever the
                // person is, not only in the activity lists.
                if self.staged.with_untracked(|s| s.confirm.is_some()) {
                    self.say(&event.text);
                }
                self.events.update(|events| {
                    if events.len() == KEPT_EVENTS {
                        events.pop_front();
                    }
                    events.push_back(event);
                });
                // Something happened: the mascot notices.
                mascot::flash(Mood::Notify, 1.4, self.mood());
            }
            ServerMsg::Error { text } => {
                // The server did not take the last change: show its draft again.
                let server = self.staged.with_untracked(|s| s.draft.clone());
                if self.draft.with_untracked(|draft| *draft != server) {
                    self.draft.set(server);
                }
                self.say(&text);
                mascot::flash(Mood::Confused, 2.0, self.mood());
            }
            ServerMsg::Notice { text } => self.say(&text),
            ServerMsg::Job {
                id,
                title,
                state,
                line,
            } => self.on_job(id, title, state, line),
            ServerMsg::History { range, points } => {
                if range == self.hist_range.get_untracked() {
                    self.history.set(points);
                }
            }
            ServerMsg::File { name, text, .. } => self.sheet.show_file(name, text),
            ServerMsg::Revisions { list } => self.revisions.set(list),
            ServerMsg::Lookups { list } => self.lookups.set(list),
            ServerMsg::PeerAdded {
                name,
                config,
                qr_svg,
            } => self.sheet.show_peer(name, config, qr_svg),
            ServerMsg::Settings { notify_url } => {
                self.notify_url.set(notify_url);
                self.say("Saved.");
            }
            ServerMsg::Release(release) => self.release.set(release),
        }
    }

    fn on_job(self, id: u64, title: String, state: JobState, line: Option<String>) {
        let mut finished_ok = false;
        // After a tab slept, the server says again where every job stands. One
        // that left the page stays away, and of the others only a failure
        // is worth showing late.
        let known = self.jobs.with_untracked(|jobs| jobs.iter().any(|j| j.id == id));
        if !known && (state == JobState::Done || self.jobs_gone.with_value(|gone| gone.contains(&id))) {
            return;
        }
        self.jobs.update(|jobs| {
            let index = jobs.iter().position(|j| j.id == id).unwrap_or_else(|| {
                jobs.push(Job {
                    id,
                    title,
                    state,
                    lines: Vec::new(),
                });
                jobs.len() - 1
            });
            let job = &mut jobs[index];
            finished_ok = job.state == JobState::Running && state == JobState::Done;
            job.state = state;
            job.lines.extend(line);
        });
        if finished_ok {
            self.leave_soon(id);
        }
        if state == JobState::Failed {
            self.jobs_hidden.update(|hidden| hidden.retain(|h| *h != id));
        }
        self.settle_mood();
    }

    /// Takes a job that went well off the page in a while, unless someone is
    /// reading its output.
    pub fn leave_soon(self, id: u64) {
        let done = self
            .jobs
            .with_untracked(|jobs| jobs.iter().any(|j| j.id == id && j.state == JobState::Done));
        if done {
            set_timeout(
                move || {
                    if !self.jobs_open.with_untracked(|open| open.contains(&id)) {
                        self.dismiss_job(id);
                    }
                },
                JOB_LINGER,
            );
        }
    }

    /// Puts a running job out of sight. It shows again if it fails.
    pub fn hide_job(self, id: u64) {
        self.jobs_hidden.update(|hidden| hidden.push(id));
        // Nobody reads its output now, so it may leave when it is done.
        self.jobs_open.update(|open| open.retain(|o| *o != id));
    }

    pub fn dismiss_job(self, id: u64) {
        self.jobs.update(|jobs| jobs.retain(|j| j.id != id));
        self.jobs_gone.update_value(|gone| gone.push(id));
        self.jobs_open.update(|open| open.retain(|o| *o != id));
        self.jobs_hidden.update(|hidden| hidden.retain(|h| *h != id));
    }

    // ---- Safe apply ------------------------------------------------------

    /// The server says how long is left to keep what was applied; count
    /// down here between its reports.
    fn count_down_from(self, confirm: Option<u32>) {
        if let Some(timer) = self.confirm_timer.get_value() {
            timer.clear();
        }
        self.confirm_timer.set_value(None);
        self.confirm_left.set(confirm);
        if confirm.is_some() {
            let timer = set_interval_with_handle(
                move || {
                    // At zero the server puts the earlier settings back and says so.
                    self.confirm_left
                        .update(|left| *left = left.map(|s| s.saturating_sub(1)));
                },
                Duration::from_secs(1),
            )
            .ok();
            self.confirm_timer.set_value(timer);
        }
    }

    // ---- History ---------------------------------------------------------

    /// Asks for history if the overview is showing and what is here is old.
    pub fn refresh_history(self, force: bool) {
        let now = js_sys::Date::now();
        let wait = if self.history.with_untracked(Vec::len) < 2 {
            HISTORY_FIRST_MS
        } else {
            HISTORY_EVERY_MS
        };
        let showing = self.route.with_untracked(|r| r.page == "overview");
        if !showing
            || !self.online.get_untracked()
            || (!force && now - self.hist_asked.get_value() < wait)
        {
            return;
        }
        self.hist_asked.set_value(now);
        self.send(&ClientMsg::History {
            range: self.hist_range.get_untracked(),
        });
    }

    // ---- The mascot's mood -----------------------------------------------

    /// What the mascot should look like when nothing is passing.
    pub fn mood(self) -> Mood {
        if self.away.get_untracked() {
            return Mood::Sleepy;
        }
        if self
            .jobs
            .with_untracked(|jobs| jobs.iter().any(|j| j.state == JobState::Running))
        {
            return Mood::Working;
        }
        if self.confirm_left.get_untracked().is_some() {
            return Mood::Thinking;
        }
        self.snap.with_untracked(|snap| {
            let any = |level| snap.open_alerts().any(|a| a.level == level);
            if snap.has_alert("internet") {
                Mood::Sad
            } else if any(Level::Critical) {
                Mood::Alert
            } else if any(Level::Warn) {
                Mood::Confused
            } else if snap.internet.down * 8.0 > 60_000_000.0 {
                // The line is busy.
                Mood::Responding
            } else {
                Mood::Idle
            }
        })
    }

    pub fn settle_mood(self) {
        mascot::rest(self.mood());
    }

    // ---- Connection ------------------------------------------------------

    pub fn set_online(self, online: bool) {
        self.online.set(online);
        if online {
            self.ever_online.set(true);
            self.retries.set_value(0);
            self.set_away(false);
        } else {
            set_timeout(
                move || {
                    if !self.online.get_untracked() {
                        self.set_away(true);
                    }
                },
                AWAY_AFTER,
            );
        }
        self.settle_mood();
    }

    fn set_away(self, away: bool) {
        self.away.set(away);
        if let Some(root) = document().document_element() {
            let _ = root.class_list().toggle_with_force("offline", away);
        }
        self.settle_mood();
    }

    /// Opens the socket. Run once logged in.
    pub fn connect(self) {
        let opened = net::open(
            move || self.set_online(true),
            move |text| {
                // A message this build does not know is skipped, not fatal.
                if let Ok(msg) = serde_json::from_str::<ServerMsg>(&text) {
                    self.on_message(msg);
                }
            },
            move || {
                self.set_online(false);
                self.retry_later();
            },
        );
        if !opened {
            self.set_online(false);
            self.retry_later();
        }
    }

    /// Tries again after 1 s, then 2 s, 4 s, and every 8 s after that. It
    /// goes back through the session check, in case the login is what was
    /// lost.
    pub fn retry_later(self) {
        let retries = self.retries.get_value();
        self.retries.set_value(retries + 1);
        let delay = 1000u64 << retries.min(3);
        set_timeout(move || session::boot(self), Duration::from_millis(delay));
    }
}

/// Reloads the page when the server speaks another version of the protocol,
/// or is another Beacon after an update, once per version: the page it then
/// gets is the one that goes with it. True when the page is going away. If a
/// reload did not help, the page stays, and says so if the protocol differs.
fn reload_for(protocol: u32, beacon: &str) -> bool {
    let storage = window().session_storage().ok().flatten();
    let speaks = protocol == beacon_proto::net::VERSION;
    if speaks && (beacon.is_empty() || beacon == env!("CARGO_PKG_VERSION")) {
        if let Some(storage) = storage {
            let _ = storage.remove_item(RELOADED_KEY);
        }
        return false;
    }
    let version = if speaks { beacon.to_owned() } else { protocol.to_string() };
    let tried = storage
        .as_ref()
        .and_then(|storage| storage.get_item(RELOADED_KEY).ok().flatten())
        .is_some_and(|tried| tried == version);
    if tried || storage.is_none() {
        if !speaks {
            store().say("This page and the router's Beacon are different versions. Reload once both are updated.");
        }
        return false;
    }
    if let Some(storage) = storage {
        let _ = storage.set_item(RELOADED_KEY, &version);
    }
    window().location().reload().is_ok()
}
