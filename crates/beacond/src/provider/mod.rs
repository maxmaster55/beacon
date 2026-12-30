//! Beacon's own login to the provider's account, for the data budget's
//! figure: it logs in now and then, reads what is left of the allowance and
//! hands it to [`budget::set_reading`] as if someone had typed it in.
//!
//! The provider's login is not made for machines. Logins close together
//! make it ask for an image captcha, which nobody is there to solve, and
//! wrong passwords may lock the account. So Beacon logs in rarely: shortly
//! after it starts or the login changes, then every six hours; after a
//! failure no sooner than that, and less often while failures repeat; never
//! twice within [`MIN_GAP`], not even across restarts; and never again with
//! a password the provider refused, until the login is changed or someone
//! asks for it.

mod we;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use beacon_proto::net::{Budget, LoginStatus, ProviderKind, ProviderLogin, Reading};
use chrono::Local;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;

use crate::budget::{self, GB};
use crate::Shared;

/// How often the provider is asked while all is well.
const EVERY: u64 = 6 * 3600;
/// The longest wait between tries while they keep failing.
const LONGEST: u64 = 24 * 3600;
/// The shortest time between two logins, whoever asks.
pub const MIN_GAP: u64 = 15 * 60;
/// How long after start-up, or a change of the login, the first try waits:
/// long enough for the clock to be set after a boot.
const SETTLE: u64 = 120;
/// The same for the demo, so its page has a figure soon.
const DEMO_SETTLE: u64 = 2;
/// How often the loop looks at the settings.
const TICK: Duration = Duration::from_secs(5);
/// What is known about the tries, as JSON in `meta`.
const RECORD_KEY: &str = "provider_login";

/// The login's state, shared with the page and with "Fetch now".
#[derive(Default)]
pub struct Login {
    /// How it is going; `None` while no login is set up.
    pub status: Mutex<Option<LoginStatus>>,
    /// Someone asked for a figure now.
    wake: Notify,
}

/// Why a try did not give a figure.
#[derive(Debug)]
pub enum Failure {
    /// Worth trying again later: a captcha, a busy service, an odd reply.
    Later(String),
    /// The provider refused the number and password.
    Refused(String),
}

impl Failure {
    fn text(&self) -> &str {
        match self {
            Failure::Later(text) | Failure::Refused(text) => text,
        }
    }
}

/// Bytes as lowercase hex.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The provider's name, for messages.
fn name(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::None => "your provider",
        ProviderKind::We => "WE",
    }
}

/// Stands for the login settings without holding them, so a change of them
/// can be told apart across restarts.
fn fingerprint(login: &ProviderLogin) -> String {
    let json = serde_json::to_string(login).expect("logins serialise");
    hex(&Sha256::digest(json.as_bytes()))
}

/// What is known about the tries, kept across restarts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    /// The [`fingerprint`] of the login the rest is about.
    login: String,
    /// When Beacon last tried, in Unix seconds; 0 for never.
    attempted_at: u64,
    /// When the last figure came; 0 for never.
    fetched_at: u64,
    /// Failed tries in a row.
    failures: u32,
    /// Why the last try failed; empty when it worked.
    problem: String,
    /// The provider refused the password: no more tries until the login
    /// changes or someone asks.
    stopped: bool,
}

impl Record {
    fn load(db: &crate::db::Db) -> Record {
        db.get(RECORD_KEY)
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default()
    }

    fn save(&self, db: &crate::db::Db) {
        db.set(
            RECORD_KEY,
            &serde_json::to_string(self).expect("records serialise"),
        );
    }

    /// The record for `login`: this one, or a fresh start for a login that
    /// changed. When the last try was is kept whatever the login.
    fn for_login(self, login: &str) -> Record {
        if self.login == login {
            return self;
        }
        Record {
            login: login.to_owned(),
            attempted_at: self.attempted_at,
            fetched_at: self.fetched_at,
            ..Record::default()
        }
    }

    /// When the next try is due, in Unix seconds, or `None` until the login
    /// changes. `fresh` is when Beacon started or the login changed, if no
    /// try was made since; `asked` says someone wants a figure now.
    fn due(&self, fresh: Option<u64>, asked: bool, settle: u64) -> Option<u64> {
        let gap = match self.attempted_at {
            0 => 0,
            at => at + MIN_GAP,
        };
        if asked {
            return Some(gap);
        }
        if self.stopped {
            return None;
        }
        match fresh {
            // A failing login keeps its pace across restarts.
            Some(since) if self.failures == 0 => Some((since + settle).max(gap)),
            _ => Some(self.attempted_at + wait(self.failures)),
        }
    }

    /// Notes how a try went. Returns what to say in Activity: a failure
    /// whose reason differs from the last one.
    fn note(&mut self, now: u64, result: Result<(), Failure>) -> Option<String> {
        match result {
            Ok(()) => {
                self.fetched_at = now;
                self.failures = 0;
                self.problem.clear();
                self.stopped = false;
                None
            }
            Err(failure) => {
                self.failures = self.failures.saturating_add(1);
                self.stopped = matches!(failure, Failure::Refused(_));
                let new = failure.text() != self.problem;
                self.problem = failure.text().to_owned();
                new.then(|| self.problem.clone())
            }
        }
    }

    fn status(&self, due: Option<u64>) -> LoginStatus {
        LoginStatus {
            attempted_at: self.attempted_at,
            fetched_at: self.fetched_at,
            problem: self.problem.clone(),
            next_at: due.unwrap_or(0),
        }
    }
}

/// The wait after a try: the usual interval, doubling while failures
/// repeat, up to a day.
fn wait(failures: u32) -> u64 {
    let doublings = failures.saturating_sub(1).min(2);
    (EVERY << doublings).min(LONGEST)
}

/// The login to use, from the settings that were kept, while the data
/// budget is on and a provider is chosen.
fn configured(shared: &Shared) -> Option<(Budget, ProviderLogin)> {
    let stage = shared.stage.lock().unwrap();
    let budget = &stage.kept().budget;
    (budget.enabled && budget.provider.kind != ProviderKind::None)
        .then(|| (budget.clone(), budget.provider.clone()))
}

/// Logs in to the provider and reads its figure. Blocking.
fn fetch(login: &ProviderLogin) -> Result<Reading, Failure> {
    match login.kind {
        ProviderKind::We => we::fetch(&login.number, &login.password),
        ProviderKind::None => Err(Failure::Later("No provider login is set up.".into())),
    }
}

/// A made-up figure for the demo, which never contacts a provider.
fn simulated(budget: &Budget, now: u64) -> Reading {
    let renews = budget::period(budget.reset_day, None, Local::now().date_naive()).end;
    Reading {
        remaining: 181 * GB + GB / 4,
        total: 250 * GB,
        renews_on: renews.format("%Y-%m-%d").to_string(),
        taken_at: now,
    }
}

/// One try: log in, read the figure, put it in use.
async fn attempt(shared: &Shared, budget: &Budget, login: ProviderLogin) -> Result<(), Failure> {
    let kind = login.kind;
    let reading = if shared.system.is_demo() {
        simulated(budget, beacon_kit::now())
    } else {
        // Off the async workers, and with no lock held.
        tokio::task::spawn_blocking(move || fetch(&login))
            .await
            .unwrap_or_else(|_| {
                Err(Failure::Later(format!(
                    "The login to {} stopped unexpectedly; Beacon will try again later.",
                    name(kind)
                )))
            })?
    };
    budget::set_reading(shared, reading, false)
        .map(drop)
        .map_err(|refusal| {
            Failure::Later(format!(
                "{}'s figure was not used. {}",
                name(kind),
                refusal.reason
            ))
        })
}

/// Logs in to the provider when it is due, for as long as Beacon runs.
pub async fn login_loop(shared: Arc<Shared>) {
    let settle = if shared.system.is_demo() {
        DEMO_SETTLE
    } else {
        SETTLE
    };
    let mut record = Record::load(&shared.db);
    // The login last looked at, and since when it is unchanged and untried.
    let mut seen: Option<String> = None;
    let mut fresh: Option<u64> = None;
    let mut asked = false;
    loop {
        let now = beacon_kit::now();
        let status = match configured(&shared) {
            None => {
                seen = None;
                None
            }
            Some((budget, login)) => {
                let print = fingerprint(&login);
                if seen.as_deref() != Some(print.as_str()) {
                    record = std::mem::take(&mut record).for_login(&print);
                    seen = Some(print);
                    fresh = Some(now);
                }
                // A clock put back must not put the next try off until it
                // catches up.
                record.attempted_at = record.attempted_at.min(now);
                if record
                    .due(fresh, asked, settle)
                    .is_some_and(|due| due <= now)
                {
                    // Noted before the try, so a restart in the middle counts it.
                    record.attempted_at = now;
                    record.save(&shared.db);
                    fresh = None;
                    *shared.login.status.lock().unwrap() =
                        Some(record.status(record.due(None, false, settle)));
                    let result = attempt(&shared, &budget, login).await;
                    if let Some(text) = record.note(beacon_kit::now(), result) {
                        shared.emit(text);
                    }
                    record.save(&shared.db);
                }
                Some(record.status(record.due(fresh, false, settle)))
            }
        };
        asked = false;
        *shared.login.status.lock().unwrap() = status;
        tokio::select! {
            () = tokio::time::sleep(TICK) => {}
            () = shared.login.wake.notified() => asked = true,
        }
    }
}

/// Asks for a figure now, unless the provider was asked a short while ago.
pub fn fetch_now(shared: &Shared) -> Result<String, String> {
    let status = shared
        .login
        .status
        .lock()
        .unwrap()
        .clone()
        .ok_or("Set up the login to your provider under Data budget first, and apply it.")?;
    let now = beacon_kit::now();
    let ready = status.attempted_at + MIN_GAP;
    if status.attempted_at > 0 && now < ready {
        let since = match now.saturating_sub(status.attempted_at) {
            0..60 => "less than a minute".to_owned(),
            seconds => minutes(seconds),
        };
        return Err(format!(
            "Beacon logged in {since} ago. Logins close together make the provider ask for a captcha, so try again in {}.",
            minutes(ready - now)
        ));
    }
    shared.login.wake.notify_one();
    Ok("Logging in to your provider now. This panel says how it went.".into())
}

/// Seconds as whole minutes, rounded up: "1 minute", "14 minutes".
fn minutes(seconds: u64) -> String {
    match seconds.div_ceil(60).max(1) {
        1 => "1 minute".into(),
        n => format!("{n} minutes"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: u64 = 1_800_000_000;

    fn login(password: &str) -> ProviderLogin {
        ProviderLogin {
            kind: ProviderKind::We,
            number: "0223456789".into(),
            password: password.into(),
        }
    }

    fn later() -> Failure {
        Failure::Later("WE asked for a captcha; Beacon will try again later.".into())
    }

    #[test]
    fn the_first_try_waits_a_moment_after_start() {
        let record = Record::default().for_login(&fingerprint(&login("a")));
        assert_eq!(record.due(Some(T), false, SETTLE), Some(T + SETTLE));
    }

    #[test]
    fn a_restart_does_not_log_in_again_at_once() {
        let mut record = Record::default().for_login(&fingerprint(&login("a")));
        record.attempted_at = T;
        assert_eq!(record.note(T, Ok(())), None);
        // Restarted a minute later: not before the gap.
        assert_eq!(record.due(Some(T + 60), false, SETTLE), Some(T + MIN_GAP));
        // Restarted hours later: shortly after start.
        assert_eq!(
            record.due(Some(T + 7200), false, SETTLE),
            Some(T + 7200 + SETTLE)
        );
        // Running: every six hours.
        assert_eq!(record.due(None, false, SETTLE), Some(T + EVERY));
    }

    #[test]
    fn failures_back_off_and_say_so_once() {
        let mut record = Record::default().for_login(&fingerprint(&login("a")));
        record.attempted_at = T;
        let said = record.note(T, Err(later()));
        assert_eq!(
            said.as_deref(),
            Some("WE asked for a captcha; Beacon will try again later.")
        );
        assert_eq!(record.due(None, false, SETTLE), Some(T + EVERY));
        // A restart does not hurry a failing login.
        assert_eq!(record.due(Some(T + 60), false, SETTLE), Some(T + EVERY));
        // The same reason again is not news, and the wait grows to a day.
        record.attempted_at = T + EVERY;
        assert_eq!(record.note(T + EVERY, Err(later())), None);
        assert_eq!(record.due(None, false, SETTLE), Some(T + EVERY + 2 * EVERY));
        for _ in 0..5 {
            assert_eq!(record.note(T, Err(later())), None);
        }
        assert_eq!(wait(record.failures), LONGEST);
        // Another reason is.
        let said = record.note(
            T,
            Err(Failure::Later(
                "Beacon could not read WE's figure (x).".into(),
            )),
        );
        assert!(said.is_some());
        // A figure clears it all, and the next failure is news again.
        assert_eq!(record.note(T + 1, Ok(())), None);
        assert_eq!(
            (record.failures, record.problem.as_str(), record.fetched_at),
            (0, "", T + 1)
        );
        assert!(record.note(T + 2, Err(later())).is_some());
    }

    #[test]
    fn a_refused_password_stops_until_the_login_changes() {
        let mut record = Record::default().for_login(&fingerprint(&login("wrong")));
        record.attempted_at = T;
        let refused =
            Failure::Refused("WE refused the login; check the number and password.".into());
        assert!(record.note(T, Err(refused)).is_some());
        assert_eq!(record.due(None, false, SETTLE), None);
        assert_eq!(record.due(Some(T + 86_400), false, SETTLE), None);
        assert_eq!(record.status(record.due(None, false, SETTLE)).next_at, 0);
        // Someone asking may try again, once the gap has passed.
        assert_eq!(record.due(None, true, SETTLE), Some(T + MIN_GAP));
        // The same login stays stopped; a changed one starts afresh, but
        // still not within the gap of the last try.
        let same = record.clone().for_login(&fingerprint(&login("wrong")));
        assert!(same.stopped);
        let fixed = record.for_login(&fingerprint(&login("right")));
        assert!(!fixed.stopped && fixed.problem.is_empty() && fixed.failures == 0);
        assert_eq!(fixed.due(Some(T + 60), false, SETTLE), Some(T + MIN_GAP));
        assert_eq!(
            fixed.due(Some(T + 3600), false, SETTLE),
            Some(T + 3600 + SETTLE)
        );
    }

    #[test]
    fn the_record_holds_no_secret() {
        let mut record = Record::default().for_login(&fingerprint(&login("hunter2-secret")));
        record.attempted_at = T;
        let json = serde_json::to_string(&record).unwrap();
        assert!(!json.contains("hunter2") && !json.contains("0223456789"));
        assert_ne!(fingerprint(&login("a")), fingerprint(&login("b")));
    }

    #[test]
    fn waits_are_said_in_minutes() {
        assert_eq!(minutes(0), "1 minute");
        assert_eq!(minutes(61), "2 minutes");
        assert_eq!(minutes(MIN_GAP), "15 minutes");
    }
}
