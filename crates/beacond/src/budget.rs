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

use beacon_proto::net::{Budget, BudgetState, BudgetStatus, Reading};
use chrono::{Datelike, Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};

use crate::usage::day_key;
use crate::Shared;

/// One gigabyte, as Beacon and its page write sizes.
pub const GB: u64 = 1 << 30;
/// The provider's figure in use, as JSON in `meta`.
const HELD_KEY: &str = "quota_reading";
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
pub struct Held {
    pub reading: Reading,
    /// The first day of the period it belongs to, as YYYYMMDD.
    pub start: u32,
    /// What to add to Beacon's count for the period to get the provider's.
    /// Negative when Beacon had counted more.
    pub adjust: i64,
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
/// Beacon's count of the line over the period, `today_used` its count today.
pub fn status(
    budget: &Budget,
    period: Period,
    held: Option<&Held>,
    counted: u64,
    today_used: u64,
    today: NaiveDate,
) -> Option<BudgetStatus> {
    if !budget.enabled {
        return None;
    }
    let (allowance, used) = match held {
        // Wide enough that no stored figure can overflow, then back in range.
        Some(held) => {
            let used = i128::from(counted) + i128::from(held.adjust);
            (
                held.reading.total,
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
        reading: held.map(|held| held.reading.clone()),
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
pub fn load(db: &crate::db::Db) -> Option<Held> {
    db.get(HELD_KEY)
        .and_then(|json| serde_json::from_str(&json).ok())
}

/// Stores the figure, or forgets it. Called with `shared.reading` held, so
/// that nothing changes it in between.
fn keep(shared: &Shared, slot: &mut Option<Held>, held: Option<Held>) {
    let json = held
        .as_ref()
        .map(|held| serde_json::to_string(held).expect("readings serialise"))
        .unwrap_or_default();
    shared.db.set(HELD_KEY, &json);
    *slot = held;
}

/// The period today is in, and whether `held` is in force in it. A figure
/// is for one period: it is in force only while today's period starts on
/// the day the figure's did, so it stops counting once that period ends or
/// the renewal day is moved.
fn period_with(reset_day: u8, held: Option<&Held>, today: NaiveDate) -> (Period, bool) {
    let renews = held.and_then(|held| parse_day(&held.reading.renews_on));
    let now = period(reset_day, renews, today);
    match held {
        Some(held) if held.start != day_key(now.start) => (period(reset_day, None, today), false),
        Some(_) => (now, true),
        None => (now, false),
    }
}

/// The period today is in and the provider's figure for it, if one is in
/// force. A figure out of force is kept, not dropped: a clock that is wrong
/// for a while (before it is set at boot, say) must not lose it. The next
/// figure, or Forget it, replaces it.
pub fn current(shared: &Shared, budget: &Budget, today: NaiveDate) -> (Period, Option<Held>) {
    let held = shared.reading.lock().unwrap();
    let (period, in_force) = period_with(budget.reset_day, held.as_ref(), today);
    (period, held.clone().filter(|_| in_force))
}

/// Uses the provider's figure from now on. Says what was done, or why not.
pub fn set_reading(shared: &Shared, reading: Reading) -> Result<String, Refusal> {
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
    let held = Held {
        reading,
        start: day_key(period.start),
        adjust,
    };
    keep(shared, &mut shared.reading.lock().unwrap(), Some(held));
    shared.emit(text.clone());
    if let Some(renews) = renews {
        if renewal_in(renews.year(), renews.month(), budget.reset_day) != renews {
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
            .and_then(|reading| set_reading(shared, reading));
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
        let held = |renews_on: &str, start| Held {
            reading: Reading {
                remaining: 1,
                total: 2,
                renews_on: renews_on.into(),
                taken_at: 1,
            },
            start,
            adjust: 0,
        };
        // The provider said it renews on the 17th.
        let dated = held("2026-12-17", 20261117);
        let (found, still) = period_with(1, Some(&dated), date(2026, 12, 16));
        assert!(still);
        assert_eq!(found, span(date(2026, 11, 17), date(2026, 12, 17)));
        let (found, still) = period_with(1, Some(&dated), date(2026, 12, 17));
        assert!(!still);
        assert_eq!(found, span(date(2026, 12, 1), date(2027, 1, 1)));
        // Without a date it follows the renewal day.
        let undated = held("", 20261101);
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
        };
        let today = date(2026, 11, 21);
        let span = period(1, None, today);
        let at = |budget: &Budget, counted: u64, today_used: u64| {
            status(budget, span, None, counted * GB, today_used * GB, today).unwrap()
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
        let status = status(&budget, period(1, None, last), None, 90 * GB, 0, last).unwrap();
        assert_eq!(status.today_share, 10 * GB);
        budget.enabled = false;
        assert!(super::status(&budget, span, None, 0, 0, today).is_none());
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
        let held = Held {
            reading: Reading {
                remaining: 110 * GB,
                total: 140 * GB,
                renews_on: String::new(),
                taken_at: 1,
            },
            start: 20261101,
            adjust: 5 * GB as i64,
        };
        let span = period(1, None, today);
        let status = status(&budget, span, Some(&held), 27 * GB, 2 * GB, today).unwrap();
        assert_eq!((status.allowance, status.used), (140 * GB, 32 * GB));
        assert_eq!(status.reading, Some(held.reading.clone()));
        // Beacon counted more than the provider: never below nothing.
        let held = Held {
            adjust: -30 * GB as i64,
            ..held
        };
        assert_eq!(
            super::status(&budget, span, Some(&held), 10 * GB, 0, today)
                .unwrap()
                .used,
            0
        );
        // Figures stored before there was a ceiling cannot overflow anything.
        let huge = Held {
            reading: Reading {
                remaining: 0,
                total: u64::MAX,
                ..held.reading.clone()
            },
            adjust: i64::MAX,
            ..held
        };
        let status = super::status(&budget, span, Some(&huge), u64::MAX, u64::MAX, today).unwrap();
        assert_eq!((status.used, status.state), (u64::MAX, BudgetState::Spent));
        let huge = Held {
            adjust: i64::MIN,
            ..huge
        };
        let status = super::status(&budget, span, Some(&huge), 0, u64::MAX, today).unwrap();
        assert_eq!(status.used, 0);
        assert_eq!(status.today_share, u64::MAX / 10);
    }
}
