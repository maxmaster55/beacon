//! The data budget: which billing period it is, how much of the allowance
//! is used, and the provider's own figure when someone gives it.
//!
//! Beacon's count is the whole line, from its own counters. The provider
//! counts differently, and also while Beacon is not running, so its figure,
//! when given, is taken as the truth. Beacon keeps the difference between
//! that figure and its own count for the period at the moment the figure
//! arrives, and adds it to its count until the period ends. Use between
//! when the provider took the figure and when it arrived is not in that
//! difference, which is why a figure more than an hour old is refused.

use beacon_proto::net::{
    Budget, BudgetAction, BudgetState, BudgetStatus, Compared, Config, Device, DeviceRole, Link, Reading,
};
use chrono::{Datelike, Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};

use crate::render::Enforced;
use crate::usage::day_key;
use crate::Shared;

/// One gigabyte, as Beacon and its page write sizes.
pub const GB: u64 = 1 << 30;
/// The provider's figure in use, as JSON in `meta`.
const FIGURE_KEY: &str = "quota_reading";
/// The modification time of the reading file last taken, so a restart does
/// not take it again.
const FILE_SEEN_KEY: &str = "quota_file_seen";
/// Where a program that reads the provider's account page can leave its
/// figure, in Beacon's data folder: the JSON of a [`Reading`].
pub const READING_FILE: &str = "quota-reading.json";
/// How far ahead of the router's clock a figure may say it was taken.
const CLOCK_SLACK_SECS: u64 = 60;
/// How old a figure may be: use since it was taken is not in it.
const MAX_AGE_SECS: u64 = 3_600;

/// A billing period: from `start` up to, not including, `end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Period {
    pub start: NaiveDate,
    pub end: NaiveDate,
}

/// The provider's figure, and how it relates to Beacon's own count.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Figure {
    pub reading: Reading,
    /// The first day of the period it belongs to, as YYYYMMDD.
    pub start: u32,
    /// What to add to Beacon's count for the period to get the provider's.
    /// Negative when Beacon had counted more.
    pub adjust: i64,
    /// The first figure of the period, which later ones are compared with.
    #[serde(default)]
    pub first: Option<Mark>,
}

/// Where both counts stood when the provider gave a figure.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    pub taken_at: u64,
    /// The allowance then: when it changes, such as with an add-on, what
    /// is used no longer follows on from before.
    pub total: u64,
    pub provider: u64,
    pub beacon: u64,
}

impl Mark {
    /// The mark to compare with from now on, given the one before.
    fn after(self, before: Option<Mark>) -> Mark {
        before
            .filter(|first| {
                first.total == self.total
                    && first.provider <= self.provider
                    && first.beacon <= self.beacon
                    && first.taken_at <= self.taken_at
            })
            .unwrap_or(self)
    }
}

impl Figure {
    /// What each counted since the first figure of the period.
    fn compared(&self) -> Option<Compared> {
        let first = self.first?;
        let provider = self.reading.total.checked_sub(self.reading.remaining)?;
        let beacon = i128::from(provider) - i128::from(self.adjust);
        (self.reading.taken_at > first.taken_at).then_some(Compared {
            from: first.taken_at,
            to: self.reading.taken_at,
            provider: provider.checked_sub(first.provider)?,
            beacon: u64::try_from(beacon).ok()?.checked_sub(first.beacon)?,
        })
    }
}

/// Why a figure was not used.
#[derive(Debug, PartialEq)]
pub struct Refusal {
    pub reason: String,
    /// The reason depends on the router's clock, which may be put right
    /// later, so the same figure is worth trying again.
    pub clock: bool,
}

impl Refusal {
    fn bad(reason: &str) -> Refusal {
        Refusal {
            reason: reason.to_owned(),
            clock: false,
        }
    }

    fn clock(reason: &str) -> Refusal {
        Refusal {
            reason: reason.to_owned(),
            clock: true,
        }
    }
}

/// The date in this month that falls on `day`, or the month's last day.
fn renewal_in(year: i32, month: u32, day: u8) -> NaiveDate {
    (1..=u32::from(day.max(1)))
        .rev()
        .find_map(|day| NaiveDate::from_ymd_opt(year, month, day))
        .expect("every month has a first day")
}

fn month_before(date: NaiveDate) -> (i32, u32) {
    match date.month() {
        1 => (date.year() - 1, 12),
        month => (date.year(), month - 1),
    }
}

fn month_after(date: NaiveDate) -> (i32, u32) {
    match date.month() {
        12 => (date.year() + 1, 1),
        month => (date.year(), month + 1),
    }
}

/// The period `today` is in. It renews on `renews_on` when the provider
/// said so and that is still ahead, and otherwise on `reset_day`.
pub fn period(reset_day: u8, renews_on: Option<NaiveDate>, today: NaiveDate) -> Period {
    let (end, day) = match renews_on.filter(|end| *end > today) {
        Some(end) => {
            // A renewal on the 28th of February may be the 31st's, clamped.
            let ours = renewal_in(end.year(), end.month(), reset_day) == end;
            (end, if ours { reset_day } else { end.day() as u8 })
        }
        None => {
            let this_month = renewal_in(today.year(), today.month(), reset_day);
            let end = if this_month > today {
                this_month
            } else {
                let (year, month) = month_after(today);
                renewal_in(year, month, reset_day)
            };
            (end, reset_day)
        }
    };
    let (year, month) = month_before(end);
    Period {
        start: renewal_in(year, month, day),
        end,
    }
}

/// A date written `YYYY-MM-DD`.
fn parse_day(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

/// The figure as it can be used, with its renewal date, or why not.
fn check(
    mut reading: Reading,
    now: u64,
    today: NaiveDate,
    reset_day: u8,
) -> Result<(Reading, Option<NaiveDate>), Refusal> {
    if reading.total == 0 {
        return Err(Refusal::bad("The allowance must be more than nothing."));
    }
    if reading.total > u64::from(Budget::MAX_GB) * GB {
        return Err(Refusal::bad(
            "An allowance above 100,000 GB is not a limit.",
        ));
    }
    if reading.remaining > reading.total {
        return Err(Refusal::bad(
            "What is left cannot be more than the allowance.",
        ));
    }
    if reading.taken_at == 0 {
        reading.taken_at = now;
    }
    if reading.taken_at > now + CLOCK_SLACK_SECS {
        return Err(Refusal::clock(
            "That figure says it was taken in the future. Check the router's clock.",
        ));
    }
    if reading.taken_at + MAX_AGE_SECS < now {
        return Err(Refusal::clock(
            "That figure is more than an hour old, and what was used since is not in it. Enter a fresh one.",
        ));
    }
    reading.renews_on = reading.renews_on.trim().to_owned();
    if reading.renews_on.is_empty() {
        return Ok((reading, None));
    }
    let renews = parse_day(&reading.renews_on)
        .ok_or_else(|| Refusal::bad("The renewal date must be a date like 2026-12-17."))?;
    if renews <= today {
        return Err(Refusal::clock("That renewal date has passed."));
    }
    if period(reset_day, Some(renews), today).start > today {
        return Err(Refusal::clock(
            "That renewal date is more than a month away.",
        ));
    }
    Ok((reading, Some(renews)))
}

/// Where the budget stands, or `None` while it is off. `counted` is
/// Beacon's count of the line over the period, `today_used` its count today;
/// `released` says someone asked for full speed until midnight.
pub fn status(
    budget: &Budget,
    period: Period,
    figure: Option<&Figure>,
    counted: u64,
    today_used: u64,
    today: NaiveDate,
    released: bool,
) -> Option<BudgetStatus> {
    if !budget.enabled {
        return None;
    }
    let (allowance, used) = match figure {
        // Wide enough that no stored figure can overflow, then back in range.
        Some(figure) => {
            let used = i128::from(counted) + i128::from(figure.adjust);
            (
                figure.reading.total,
                used.clamp(0, i128::from(u64::MAX)) as u64,
            )
        }
        None => (u64::from(budget.allowance_gb) * GB, counted),
    };
    // Today and every day until the renewal share what was left this morning.
    let days_left = (period.end - today).num_days().max(1) as u64;
    let today_share = allowance.saturating_sub(used).saturating_add(today_used) / days_left;
    let spent = used >= allowance;
    let heavy_day = budget.pace && !spent && today_used >= today_share;
    // What trips the action: all used, or a heavy day the warning is on for.
    let holding = (spent || heavy_day) && budget.action != BudgetAction::Alert && !released;
    let state = if spent {
        BudgetState::Spent
    } else if u128::from(used) * 100 >= u128::from(allowance) * u128::from(budget.warn_percent) {
        BudgetState::Warn
    } else if heavy_day {
        BudgetState::Pace
    } else {
        BudgetState::Fine
    };
    Some(BudgetStatus {
        allowance,
        used,
        period_start: midnight(period.start),
        renews: midnight(period.end),
        today_used,
        today_share,
        heavy_day,
        state,
        reading: figure.map(|figure| figure.reading.clone()),
        compared: figure.and_then(Figure::compared),
        holding,
        released,
        // The login's own loop knows how it is going.
        login: None,
    })
}

/// The first moment of a local date, in Unix seconds.
fn midnight(date: NaiveDate) -> u64 {
    // Where a clock change skips midnight, the day starts an hour later.
    [0, 1]
        .iter()
        .find_map(|hour| {
            let time = date.and_hms_opt(*hour, 0, 0)?;
            Local.from_local_datetime(&time).earliest()
        })
        .map_or(0, |time| time.timestamp().max(0) as u64)
}

/// Bytes as gigabytes, for messages.
pub fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / GB as f64)
}

/// The provider's figure from the last run, if one was given.
pub fn load(db: &crate::db::Db) -> Option<Figure> {
    db.get(FIGURE_KEY)
        .and_then(|json| serde_json::from_str(&json).ok())
}

/// Stores the figure, or forgets it. Called with `shared.reading` locked, so
/// that nothing changes it in between.
fn keep(shared: &Shared, slot: &mut Option<Figure>, figure: Option<Figure>) {
    let json = figure
        .as_ref()
        .map(|figure| serde_json::to_string(figure).expect("readings serialise"))
        .unwrap_or_default();
    shared.db.set(FIGURE_KEY, &json);
    *slot = figure;
}

/// The period today is in, and whether `figure` is in force in it. A figure
/// is for one period: it is in force only while today's period starts on
/// the day the figure's did, so it stops counting once that period ends or
/// the renewal day is moved.
fn period_with(reset_day: u8, figure: Option<&Figure>, today: NaiveDate) -> (Period, bool) {
    let renews = figure.and_then(|figure| parse_day(&figure.reading.renews_on));
    let now = period(reset_day, renews, today);
    match figure {
        Some(figure) if figure.start != day_key(now.start) => {
            (period(reset_day, None, today), false)
        }
        Some(_) => (now, true),
        None => (now, false),
    }
}

/// The period today is in and the provider's figure for it, if one is in
/// force. A figure out of force is kept, not dropped: a clock that is wrong
/// for a while (before it is set at boot, say) must not lose it. The next
/// figure, or Forget it, replaces it.
pub fn current(shared: &Shared, budget: &Budget, today: NaiveDate) -> (Period, Option<Figure>) {
    let figure = shared.reading.lock().unwrap();
    let (period, in_force) = period_with(budget.reset_day, figure.as_ref(), today);
    (period, figure.clone().filter(|_| in_force))
}

/// Where the last renewal that did not match the settings is kept, as
/// `<the provider's>/<the setting>`.
const RENEWAL_SAID_KEY: &str = "budget_renewal_said";

/// Uses the provider's figure from now on. Says what was done, or why not.
/// In Activity that is said when a person `asked` for it, and for the first
/// one: a program can bring a new figure every minute.
pub fn set_reading(shared: &Shared, reading: Reading, asked: bool) -> Result<String, Refusal> {
    let budget = shared.stage.lock().unwrap().applied.budget.clone();
    let today = Local::now().date_naive();
    let (reading, renews) = check(reading, beacon_kit::now(), today, budget.reset_day)?;
    let period = period(budget.reset_day, renews, today);
    let counted = {
        let mut usage = shared.usage.lock().unwrap();
        if usage.stale(today, period.start) {
            usage.roll(&shared.db, today, period.start);
        }
        usage.line().1.total()
    };
    let used = reading.total - reading.remaining;
    let text = format!(
        "Your provider's figure is in use: {} left of {}.",
        gb(reading.remaining),
        gb(reading.total)
    );
    // `used` is at most 100,000 GB and the count is clamped, so this
    // cannot overflow.
    let adjust = used as i64 - counted.min(i64::MAX as u64) as i64;
    let mark = Mark {
        taken_at: reading.taken_at,
        total: reading.total,
        provider: used,
        beacon: counted,
    };
    let start = day_key(period.start);
    let first = {
        let mut slot = shared.reading.lock().unwrap();
        let before = slot.as_ref().filter(|figure| figure.start == start);
        let figure = Figure {
            reading,
            start,
            adjust,
            first: Some(mark.after(before.and_then(|figure| figure.first))),
        };
        let first = slot.is_none();
        keep(shared, &mut slot, Some(figure));
        first
    };
    if asked || first {
        shared.emit(text.clone());
    }
    if let Some(renews) = renews {
        let differs = renewal_in(renews.year(), renews.month(), budget.reset_day) != renews;
        let what = format!("{renews}/{}", budget.reset_day);
        if differs && shared.db.get(RENEWAL_SAID_KEY).as_ref() != Some(&what) {
            shared.db.set(RENEWAL_SAID_KEY, &what);
            shared.emit(format!(
                "Your provider says the allowance renews on {}, but the data budget is set to renew on day {} of the month. Change it under Data budget if the provider is right.",
                renews.format("%-d %B"),
                budget.reset_day
            ));
        }
    }
    Ok(text)
}

/// Goes back to Beacon's own count.
pub fn clear_reading(shared: &Shared) {
    keep(shared, &mut shared.reading.lock().unwrap(), None);
}

/// Watches the reading file, for the observe loop.
#[derive(Default)]
pub struct ReadingFile {
    /// The file that was last said to be unusable for a reason of the
    /// clock's: it is tried again each time, but said only once.
    reported: Option<String>,
}

impl ReadingFile {
    /// Takes the file when it has changed since it was last taken. One that
    /// cannot be used says why, once, in Activity. One refused because of
    /// the clock is tried again until the clock agrees.
    pub fn poll(&mut self, shared: &Shared) {
        let path = shared.run.with_file_name(READING_FILE);
        let Ok(modified) = std::fs::metadata(&path).and_then(|meta| meta.modified()) else {
            return;
        };
        let stamp = modified
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos())
            .to_string();
        if shared.db.get(FILE_SEEN_KEY).as_deref() == Some(stamp.as_str()) {
            return;
        }
        let taken = std::fs::read_to_string(&path)
            .map_err(|e| Refusal::bad(&e.to_string()))
            .and_then(|json| {
                serde_json::from_str::<Reading>(&json).map_err(|e| Refusal::bad(&e.to_string()))
            })
            .and_then(|reading| set_reading(shared, reading, false));
        match taken {
            Err(refusal) if refusal.clock => {
                if self.reported.as_deref() != Some(stamp.as_str()) {
                    shared.emit(format!(
                        "{} was not used yet. {}",
                        path.display(),
                        refusal.reason
                    ));
                    self.reported = Some(stamp);
                }
            }
            Err(refusal) => {
                shared.db.set(FILE_SEEN_KEY, &stamp);
                shared.emit(format!(
                    "{} was not used. {}",
                    path.display(),
                    refusal.reason
                ));
            }
            Ok(_) => {
                shared.db.set(FILE_SEEN_KEY, &stamp);
            }
        }
    }
}

/// The day someone asked for full speed until midnight, as YYYYMMDD.
const RELEASE_KEY: &str = "budget_release";

/// Whether someone asked for full speed today.
pub fn released(db: &crate::db::Db, today: NaiveDate) -> bool {
    db.get(RELEASE_KEY).as_deref() == Some(day_key(today).to_string().as_str())
}

/// Full speed until midnight: the holds lift, and come back tomorrow if
/// the budget still calls for them.
pub fn release(db: &crate::db::Db, today: NaiveDate) {
    db.set(RELEASE_KEY, &day_key(today).to_string());
}

/// Hardware addresses the data budget never holds back: the router's own
/// ports, and the modem, which in a shared subnet carries everyone's
/// internet. The rules spare them anyway; this keeps them out of the sets.
pub fn spared(config: &Config, devices: &[Device], links: &[Link]) -> Vec<String> {
    let modem = |device: &Device| {
        (!config.wan.gateway.is_empty() && device.ip == config.wan.gateway)
            || config
                .rule_for(&device.mac)
                .is_some_and(|rule| rule.role == DeviceRole::Modem)
    };
    let mut macs: Vec<String> = devices
        .iter()
        .filter(|device| modem(device))
        .map(|device| device.mac.clone())
        .chain(links.iter().map(|link| link.mac.to_ascii_lowercase()))
        .collect();
    macs.sort();
    macs.dedup();
    macs
}

/// The devices the data budget holds back now: those it cuts off, and
/// those it slows. Nothing unless `status` says it is holding.
pub fn enforce(
    config: &Config,
    status: Option<&BudgetStatus>,
    devices: &[Device],
    spared: &[String],
) -> Enforced {
    let mut held = Enforced::default();
    if !status.is_some_and(|status| status.holding) {
        return held;
    }
    let rule = |mac: &str| config.rule_for(mac);
    let chosen = |mac: &str| rule(mac).is_some_and(|rule| rule.hold);
    let mut macs: Vec<String> = devices
        .iter()
        .map(|device| device.mac.clone())
        .filter(|mac| !spared.contains(mac))
        .collect();
    macs.sort();
    match config.budget.action {
        BudgetAction::Alert => {}
        BudgetAction::Slow => {
            // An access point would slow every device behind it as one, so
            // "every device" leaves it out unless it was chosen itself.
            let access_point =
                |mac: &str| rule(mac).is_some_and(|rule| rule.role == DeviceRole::Ap);
            held.slowed = macs
                .into_iter()
                .filter(|mac| chosen(mac) || (config.budget.everyone && !access_point(mac)))
                .filter(|mac| !rule(mac).is_some_and(|rule| rule.unlimited))
                .collect();
        }
        // Never everyone: validation refuses it, and only chosen devices
        // are taken here in any case.
        BudgetAction::Block => held.paused = macs.into_iter().filter(|mac| chosen(mac)).collect(),
    }
    held
}

/// Whether the budget's holds were said to have begun, so a restart during
/// a hold does not say it again.
const ANNOUNCED_KEY: &str = "budget_holds_announced";

/// True when whether the budget holds devices back has changed since it
/// was last said, and notes that it now has been.
pub fn holds_changed(db: &crate::db::Db, held: &Enforced) -> bool {
    let now = if held.is_empty() { "0" } else { "1" };
    let said = db.get(ANNOUNCED_KEY).unwrap_or_else(|| "0".into());
    if said == now {
        return false;
    }
    db.set(ANNOUNCED_KEY, now);
    true
}

/// What to say when the data budget starts or stops holding devices back.
pub fn news(config: &Config, status: Option<&BudgetStatus>, held: &Enforced) -> String {
    let Some(status) = status.filter(|status| status.holding && !held.is_empty()) else {
        return "The data budget no longer holds devices back.".into();
    };
    let (why, until) = if status.state == BudgetState::Spent {
        ("The data budget is used up", "the allowance renews")
    } else {
        ("Today has used its share of the data budget", "midnight")
    };
    let count = |n: usize| {
        if n == 1 {
            "1 device".to_owned()
        } else {
            format!("{n} devices")
        }
    };
    match config.budget.action {
        BudgetAction::Block => format!(
            "{why}: {} cut off from the internet until {until}.",
            count(held.paused.len())
        ),
        _ => format!(
            "{why}: {} slowed to {} Mb/s until {until}.",
            count(held.slowed.len()),
            config.budget.slow_mbit
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn span(start: NaiveDate, end: NaiveDate) -> Period {
        Period { start, end }
    }

    #[test]
    fn the_period_runs_from_one_renewal_to_the_next() {
        let today = date(2026, 11, 30);
        assert_eq!(
            period(1, None, today),
            span(date(2026, 11, 1), date(2026, 12, 1))
        );
        assert_eq!(
            period(17, None, today),
            span(date(2026, 11, 17), date(2026, 12, 17))
        );
        // On the renewal day the new period has begun.
        assert_eq!(
            period(30, None, today),
            span(date(2026, 11, 30), date(2026, 12, 30))
        );
        // The year turns.
        assert_eq!(
            period(5, None, date(2026, 12, 20)),
            span(date(2026, 12, 5), date(2027, 1, 5))
        );
        assert_eq!(
            period(15, None, date(2027, 1, 3)),
            span(date(2026, 12, 15), date(2027, 1, 15))
        );
    }

    #[test]
    fn a_short_month_renews_on_its_last_day() {
        assert_eq!(
            period(31, None, date(2027, 2, 27)),
            span(date(2027, 1, 31), date(2027, 2, 28))
        );
        assert_eq!(
            period(31, None, date(2027, 2, 28)),
            span(date(2027, 2, 28), date(2027, 3, 31))
        );
        assert_eq!(
            period(30, None, date(2028, 2, 29)),
            span(date(2028, 2, 29), date(2028, 3, 30))
        );
        assert_eq!(
            period(31, None, date(2026, 4, 30)),
            span(date(2026, 4, 30), date(2026, 5, 31))
        );
    }

    #[test]
    fn the_providers_renewal_date_wins_until_it_passes() {
        let today = date(2026, 11, 30);
        let renews = Some(date(2026, 12, 17));
        assert_eq!(
            period(1, renews, today),
            span(date(2026, 11, 17), date(2026, 12, 17))
        );
        // A clamped renewal keeps the day it stands for.
        assert_eq!(
            period(31, Some(date(2027, 2, 28)), date(2027, 2, 10)),
            span(date(2027, 1, 31), date(2027, 2, 28))
        );
        // Once it has passed, the setting decides again.
        assert_eq!(
            period(1, renews, date(2026, 12, 17)),
            span(date(2026, 12, 1), date(2027, 1, 1))
        );
    }

    #[test]
    fn a_figure_lapses_when_its_period_ends_or_the_renewal_day_moves() {
        let figure = |renews_on: &str, start| Figure {
            reading: Reading {
                remaining: 1,
                total: 2,
                renews_on: renews_on.into(),
                taken_at: 1,
            },
            start,
            adjust: 0,
            first: None,
        };
        // The provider said it renews on the 17th.
        let dated = figure("2026-12-17", 20261117);
        let (found, still) = period_with(1, Some(&dated), date(2026, 12, 16));
        assert!(still);
        assert_eq!(found, span(date(2026, 11, 17), date(2026, 12, 17)));
        let (found, still) = period_with(1, Some(&dated), date(2026, 12, 17));
        assert!(!still);
        assert_eq!(found, span(date(2026, 12, 1), date(2027, 1, 1)));
        // Without a date it follows the renewal day.
        let undated = figure("", 20261101);
        assert!(period_with(1, Some(&undated), date(2026, 11, 30)).1);
        assert!(!period_with(1, Some(&undated), date(2026, 12, 1)).1);
        assert!(!period_with(17, Some(&undated), date(2026, 11, 30)).1);
        assert!(!period_with(17, None, date(2026, 11, 30)).1);
        // A clock that wanders out of the period and back finds it again:
        // being out of force does not drop it.
        assert!(!period_with(1, Some(&dated), date(2027, 3, 1)).1);
        assert!(period_with(1, Some(&dated), date(2026, 12, 2)).1);
    }

    #[test]
    fn a_figure_is_checked_before_it_is_used() {
        let today = date(2026, 11, 30);
        let now = 1_764_500_000;
        let reading = |remaining, total, renews_on: &str, taken_at| Reading {
            remaining,
            total,
            renews_on: renews_on.into(),
            taken_at,
        };
        let (taken, renews) = check(reading(1, 2, " 2026-12-17 ", 0), now, today, 1).unwrap();
        assert_eq!(
            (taken.taken_at, taken.renews_on.as_str()),
            (now, "2026-12-17")
        );
        assert_eq!(renews, Some(date(2026, 12, 17)));
        assert_eq!(
            check(reading(1, 2, "", now), now, today, 1).unwrap().1,
            None
        );
        let max = u64::from(Budget::MAX_GB) * GB;
        assert!(check(reading(0, max, "", now), now, today, 1).is_ok());
        assert!(check(reading(1, 2, "", now - 3_000), now, today, 1).is_ok());
        for (bad, why, clock) in [
            (reading(1, 0, "", now), "more than nothing", false),
            (reading(0, max + 1, "", now), "not a limit", false),
            (reading(0, 1 << 63, "", now), "not a limit", false),
            (reading(3, 2, "", now), "cannot be more", false),
            (reading(1, 2, "17 December", now), "a date like", false),
            (reading(1, 2, "", now + 3_600), "future", true),
            (
                reading(1, 2, "", now - 3_700),
                "more than an hour old",
                true,
            ),
            (reading(1, 2, "2026-11-30", now), "has passed", true),
            (reading(1, 2, "2027-01-17", now), "more than a month", true),
        ] {
            let refusal = check(bad, now, today, 1).unwrap_err();
            assert!(refusal.reason.contains(why), "{why}");
            assert_eq!(refusal.clock, clock, "{why}");
        }
    }

    #[test]
    fn the_budget_says_how_far_it_has_got() {
        let mut budget = Budget {
            enabled: true,
            allowance_gb: 100,
            reset_day: 1,
            warn_percent: 80,
            pace: true,
            ..Budget::default()
        };
        let today = date(2026, 11, 21);
        let span = period(1, None, today);
        let at = |budget: &Budget, counted: u64, today_used: u64| {
            status(
                budget,
                span,
                None,
                counted * GB,
                today_used * GB,
                today,
                false,
            )
            .unwrap()
        };
        // 10 days to go, today included, and 60 GB left this morning: 6 GB a day.
        let fine = at(&budget, 40, 0);
        assert_eq!((fine.allowance, fine.used), (100 * GB, 40 * GB));
        assert_eq!(fine.today_share, 6 * GB);
        assert_eq!(fine.state, BudgetState::Fine);
        assert_eq!(at(&budget, 46, 6).today_share, 6 * GB);
        assert_eq!(at(&budget, 46, 6).state, BudgetState::Pace);
        assert!(at(&budget, 46, 6).heavy_day && !at(&budget, 46, 5).heavy_day);
        // A heavy day is still one when the warning share is passed too...
        assert!(at(&budget, 85, 6).heavy_day);
        // ...but not once all is used.
        assert!(!at(&budget, 100, 6).heavy_day);
        assert_eq!(at(&budget, 80, 1).state, BudgetState::Warn);
        assert_eq!(at(&budget, 100, 1).state, BudgetState::Spent);
        budget.pace = false;
        assert_eq!(at(&budget, 46, 6).state, BudgetState::Fine);
        // The last day of the period has all that is left.
        let last = date(2026, 11, 30);
        let status = status(
            &budget,
            period(1, None, last),
            None,
            90 * GB,
            0,
            last,
            false,
        )
        .unwrap();
        assert_eq!(status.today_share, 10 * GB);
        budget.enabled = false;
        assert!(super::status(&budget, span, None, 0, 0, today, false).is_none());
    }

    #[test]
    fn the_providers_figure_replaces_the_allowance_and_corrects_the_count() {
        let budget = Budget {
            enabled: true,
            allowance_gb: 100,
            ..Budget::default()
        };
        let today = date(2026, 11, 21);
        // The provider said 30 GB of 140 were used when Beacon had counted 25.
        let figure = Figure {
            reading: Reading {
                remaining: 110 * GB,
                total: 140 * GB,
                renews_on: String::new(),
                taken_at: 1,
            },
            start: 20261101,
            adjust: 5 * GB as i64,
            first: None,
        };
        let span = period(1, None, today);
        let status = status(&budget, span, Some(&figure), 27 * GB, 2 * GB, today, false).unwrap();
        assert_eq!((status.allowance, status.used), (140 * GB, 32 * GB));
        assert_eq!(status.reading, Some(figure.reading.clone()));
        // Beacon counted more than the provider: never below nothing.
        let figure = Figure {
            adjust: -30 * GB as i64,
            ..figure
        };
        assert_eq!(
            super::status(&budget, span, Some(&figure), 10 * GB, 0, today, false)
                .unwrap()
                .used,
            0
        );
        // Figures stored before there was a ceiling cannot overflow anything.
        let huge = Figure {
            reading: Reading {
                remaining: 0,
                total: u64::MAX,
                ..figure.reading.clone()
            },
            adjust: i64::MAX,
            ..figure
        };
        let status =
            super::status(&budget, span, Some(&huge), u64::MAX, u64::MAX, today, false).unwrap();
        assert_eq!((status.used, status.state), (u64::MAX, BudgetState::Spent));
        let huge = Figure {
            adjust: i64::MIN,
            ..huge
        };
        let status = super::status(&budget, span, Some(&huge), 0, u64::MAX, today, false).unwrap();
        assert_eq!(status.used, 0);
        assert_eq!(status.today_share, u64::MAX / 10);
    }

    #[test]
    fn compares_what_both_counted_between_two_figures() {
        let mark = |taken_at, total, provider, beacon| Mark {
            taken_at,
            total: total * GB,
            provider: provider * GB,
            beacon: beacon * GB,
        };
        let figure = |first, now: Mark| Figure {
            reading: Reading {
                remaining: now.total - now.provider,
                total: now.total,
                renews_on: String::new(),
                taken_at: now.taken_at,
            },
            start: 20261201,
            adjust: now.provider as i64 - now.beacon as i64,
            first: Some(first),
        };
        // Beacon came later than the period began, and counted less so far.
        let first = mark(10, 140, 30, 5);
        assert_eq!(first.after(None), first);
        assert_eq!(figure(first, first).compared(), None);
        let second = mark(20, 140, 42, 16);
        assert_eq!(second.after(Some(first)), first);
        let both = figure(first, second).compared().unwrap();
        assert_eq!((both.from, both.to), (10, 20));
        assert_eq!((both.provider, both.beacon), (12 * GB, 11 * GB));
        // An add-on, or a count that began again: compared from there on.
        for other in [mark(20, 200, 42, 16), mark(20, 140, 2, 16), mark(20, 140, 42, 1)] {
            assert_eq!(other.after(Some(first)), other);
        }
    }

    #[test]
    fn the_action_trips_on_a_spent_budget_or_a_heavy_day_unless_released() {
        let mut budget = Budget {
            enabled: true,
            allowance_gb: 100,
            action: BudgetAction::Slow,
            ..Budget::default()
        };
        let today = date(2026, 11, 21);
        let span = period(1, None, today);
        let at = |budget: &Budget, counted: u64, today_used: u64, released: bool| {
            status(
                budget,
                span,
                None,
                counted * GB,
                today_used * GB,
                today,
                released,
            )
            .unwrap()
        };
        assert!(!at(&budget, 40, 0, false).holding);
        // A heavy day, and a spent allowance.
        assert!(at(&budget, 46, 6, false).holding);
        assert!(at(&budget, 100, 0, false).holding);
        // Full speed until midnight.
        let released = at(&budget, 100, 0, true);
        assert!(!released.holding && released.released);
        // Past the warning share alone trips nothing.
        assert!(!at(&budget, 85, 0, false).holding);
        // Without the heavy-day warning, only a spent allowance trips it.
        budget.pace = false;
        assert!(!at(&budget, 46, 6, false).holding && at(&budget, 100, 0, false).holding);
        // Only alerts: nothing held.
        budget.action = BudgetAction::Alert;
        assert!(!at(&budget, 100, 0, false).holding);
    }

    fn device(mac: &str, ip: &str) -> Device {
        Device {
            mac: mac.into(),
            ip: ip.into(),
            ..Device::default()
        }
    }

    #[test]
    fn the_budget_holds_back_whom_it_should() {
        const TV: &str = "aa:00:00:00:00:01";
        const LAPTOP: &str = "aa:00:00:00:00:02";
        const NAS: &str = "aa:00:00:00:00:03";
        const MODEM: &str = "aa:00:00:00:00:04";
        let devices = [
            device(TV, "10.10.10.50"),
            device(LAPTOP, "10.10.10.51"),
            device(NAS, "10.10.10.52"),
            device(MODEM, "10.10.10.1"),
        ];
        let mut config = Config::default();
        config.wan.mode = beacon_proto::net::WanMode::Shared;
        config.wan.gateway = "10.10.10.1".into();
        config.rule_mut(TV).hold = true;
        config.rule_mut(NAS).unlimited = true;
        config.rule_mut(MODEM).hold = true;
        let links = [Link {
            mac: "AA:00:00:00:00:09".into(),
            ..Link::default()
        }];
        let spared = spared(&config, &devices, &links);
        assert_eq!(spared, [MODEM, "aa:00:00:00:00:09"]);
        let holding = BudgetStatus {
            holding: true,
            ..BudgetStatus::default()
        };
        let enforce = |config: &Config| enforce(config, Some(&holding), &devices, &spared);

        config.budget.action = BudgetAction::Slow;
        assert_eq!(enforce(&config).slowed, [TV]);
        config.budget.everyone = true;
        // Everyone but the unlimited and the modem.
        assert_eq!(enforce(&config).slowed, [TV, LAPTOP]);
        assert!(enforce(&config).paused.is_empty());
        // An access point is not "everyone"; chosen, it is held.
        config.rule_mut(LAPTOP).role = DeviceRole::Ap;
        assert_eq!(enforce(&config).slowed, [TV]);
        config.rule_mut(LAPTOP).hold = true;
        assert_eq!(enforce(&config).slowed, [TV, LAPTOP]);
        config.rule_mut(LAPTOP).hold = false;
        config.rule_mut(LAPTOP).role = DeviceRole::Auto;

        config.budget.action = BudgetAction::Block;
        // Even if it were asked to, Block takes only the chosen.
        assert_eq!(enforce(&config).paused, [TV]);
        assert!(enforce(&config).slowed.is_empty());
        config.budget.everyone = false;
        assert_eq!(enforce(&config).paused, [TV]);

        // Not holding, or released: nothing.
        let calm = BudgetStatus::default();
        assert_eq!(
            super::enforce(&config, Some(&calm), &devices, &spared),
            Enforced::default()
        );
        assert_eq!(
            super::enforce(&config, None, &devices, &spared),
            Enforced::default()
        );
    }

    #[test]
    fn holds_are_announced_with_their_reason_and_end() {
        let mut config = Config::default();
        config.budget.action = BudgetAction::Slow;
        let held = Enforced {
            paused: Vec::new(),
            slowed: vec!["a".into(), "b".into()],
        };
        let mut status = BudgetStatus {
            holding: true,
            state: BudgetState::Spent,
            ..BudgetStatus::default()
        };
        assert_eq!(
            news(&config, Some(&status), &held),
            "The data budget is used up: 2 devices slowed to 2 Mb/s until the allowance renews."
        );
        status.state = BudgetState::Pace;
        config.budget.action = BudgetAction::Block;
        let held = Enforced {
            paused: vec!["a".into()],
            slowed: Vec::new(),
        };
        assert_eq!(
            news(&config, Some(&status), &held),
            "Today has used its share of the data budget: 1 device cut off from the internet until midnight."
        );
        assert_eq!(
            news(&config, None, &held),
            "The data budget no longer holds devices back."
        );
        // Holding nobody is not news of a hold.
        assert_eq!(
            news(&config, Some(&status), &Enforced::default()),
            "The data budget no longer holds devices back."
        );
    }

    #[test]
    fn a_hold_is_announced_once_even_across_a_restart() {
        let db = crate::db::Db::in_memory(crate::db::MIGRATIONS);
        let held = Enforced {
            paused: Vec::new(),
            slowed: vec!["a".into()],
        };
        assert!(!holds_changed(&db, &Enforced::default()));
        assert!(holds_changed(&db, &held));
        // The same hold on the next tick, or after a restart: not news.
        assert!(!holds_changed(&db, &held));
        assert!(holds_changed(&db, &Enforced::default()));
        assert!(!holds_changed(&db, &Enforced::default()));
    }
}
