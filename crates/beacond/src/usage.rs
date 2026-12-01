//! What the internet line and each device used, today and over the billing
//! period, kept in the database. Today's figures are written every half
//! minute and when the day changes, so stopping `beacond` loses up to half
//! a minute of counting.
//!
//! The kernel's counters start again whenever the rules are reloaded and
//! when a device's entry expires after a day idle; [`Counter`] turns them
//! into what was added. Traffic while `beacond` is not running is not
//! counted by anything.

use std::collections::{HashMap, HashSet};

use beacon_proto::net::Used;
use chrono::{Datelike, Days, NaiveDate};

use crate::db::{Db, Store};

/// The `who` of the whole line in the `usage` table.
pub const LINE: &str = "line";
/// Days of use kept: a year, and a period's worth to compare it with.
const KEEP_DAYS: u64 = 400;

/// Turns readings of a counter that only grows, or starts again from
/// zero, into what was added between them.
#[derive(Clone, Copy, Debug, Default)]
pub struct Counter {
    last: Option<u64>,
}

impl Counter {
    /// What was added since the last reading. The first reading only sets
    /// the starting point: what was counted before is not news. A total
    /// below the last one means the counter began again, so all of it is new.
    pub fn take(&mut self, total: u64) -> u64 {
        let added = match self.last {
            None => 0,
            Some(last) if total >= last => total - last,
            Some(_) => total,
        };
        self.last = Some(total);
        added
    }
}

/// A local date as the `usage` table keys it: YYYYMMDD.
pub fn day_key(date: NaiveDate) -> u32 {
    date.year() as u32 * 10_000 + date.month() * 100 + date.day()
}

/// Use today and earlier in the period, by hardware address and for the line.
#[derive(Default)]
pub struct Usage {
    /// The day being counted and the day its period began, as [`day_key`]s;
    /// 0 until the first [`Usage::roll`].
    day: u32,
    period_start: u32,
    today: HashMap<String, Used>,
    /// The period's days before today, from the database.
    earlier: HashMap<String, Used>,
    /// Who used something today since it was last saved.
    changed: HashSet<String>,
}

impl Usage {
    /// True when `day` or the period it falls in is not the one being counted.
    pub fn stale(&self, day: NaiveDate, period_start: NaiveDate) -> bool {
        self.day != day_key(day) || self.period_start != day_key(period_start)
    }

    /// Saves what was counted, then counts `day`, in the period that began
    /// on `period_start`, from what the database has.
    pub fn roll(&mut self, db: &Db, day: NaiveDate, period_start: NaiveDate) {
        self.flush(db);
        let (key, start) = (day_key(day), day_key(period_start));
        if key != self.day {
            if let Some(oldest) = day.checked_sub_days(Days::new(KEEP_DAYS)) {
                db.prune_usage(day_key(oldest));
            }
        }
        // Keys sort as dates do, so the day after is any larger number.
        self.today = db.usage_between(key, key + 1);
        self.earlier = db.usage_between(start, key);
        (self.day, self.period_start) = (key, start);
    }

    /// Adds to what a device used today.
    pub fn add(&mut self, mac: &str, used: Used) {
        if used != Used::default() {
            *self.today.entry(mac.to_owned()).or_default() += used;
            self.changed.insert(mac.to_owned());
        }
    }

    /// Adds to what the whole line carried today.
    pub fn add_line(&mut self, used: Used) {
        self.add(LINE, used);
    }

    /// Writes today's totals of those that changed.
    pub fn flush(&mut self, db: &Db) {
        for who in self.changed.drain() {
            db.save_usage(self.day, &who, self.today[&who]);
        }
    }

    /// What a device used today, and in the period so far.
    pub fn of(&self, mac: &str) -> (Used, Used) {
        let today = self.today.get(mac).copied().unwrap_or_default();
        let mut period = self.earlier.get(mac).copied().unwrap_or_default();
        period += today;
        (today, period)
    }

    /// What the whole line carried today, and in the period so far.
    pub fn line(&self) -> (Used, Used) {
        self.of(LINE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::MIGRATIONS;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    const TV: &str = "a8:23:fe:91:0c:5e";

    #[test]
    fn counters_survive_being_reset() {
        let mut counter = Counter::default();
        // What was counted before the first look is not news.
        assert_eq!(counter.take(1_000_000), 0);
        assert_eq!(counter.take(3_000_000), 2_000_000);
        // The rules were reloaded and the counter began again.
        assert_eq!(counter.take(500), 500);
        assert_eq!(counter.take(500), 0);
    }

    #[test]
    fn use_is_summed_per_day_and_over_the_period_and_survives_a_restart() {
        let db = Db::in_memory(MIGRATIONS);
        let used = |down, up| Used { down, up };
        db.save_usage(20261116, TV, used(1_000, 100));
        // Before the period: not part of it.
        db.save_usage(20261115, TV, used(9_999, 9_999));

        let mut usage = Usage::default();
        assert!(usage.stale(date(2026, 11, 30), date(2026, 11, 16)));
        usage.roll(&db, date(2026, 11, 30), date(2026, 11, 16));
        assert!(!usage.stale(date(2026, 11, 30), date(2026, 11, 16)));
        usage.add(TV, used(20, 2));
        usage.add(TV, used(30, 3));
        usage.add_line(used(70, 7));
        assert_eq!(usage.of(TV), (used(50, 5), used(1_050, 105)));
        assert_eq!(usage.line(), (used(70, 7), used(70, 7)));

        // A restart: what was saved comes back, and today goes on from it.
        usage.flush(&db);

        let mut again = Usage::default();
        again.roll(&db, date(2026, 11, 30), date(2026, 11, 16));
        assert_eq!(again.of(TV), (used(50, 5), used(1_050, 105)));

        // A new day starts today again; the period keeps yesterday.
        again.add(TV, used(1, 1));
        again.roll(&db, date(2026, 12, 1), date(2026, 11, 16));
        assert_eq!(again.of(TV), (Used::default(), used(1_051, 106)));
        // A new period starts both again.
        again.roll(&db, date(2026, 12, 16), date(2026, 12, 16));
        assert_eq!(again.of(TV), (Used::default(), Used::default()));
        // Days older than what is kept are forgotten: 400 days before
        // 25 December 2027 is 20 November 2026.
        again.roll(&db, date(2027, 12, 25), date(2027, 12, 16));
        assert!(db.usage_between(0, 20261120).is_empty());
        assert_eq!(db.usage_between(20261120, 20261201)[TV], used(51, 6));
    }

    #[test]
    fn only_what_changed_is_written_again() {
        let db = Db::in_memory(MIGRATIONS);
        let used = |down, up| Used { down, up };
        let mut usage = Usage::default();
        usage.roll(&db, date(2026, 11, 30), date(2026, 11, 1));
        usage.add(TV, used(5, 5));
        usage.add_line(used(9, 9));
        usage.flush(&db);
        // Someone else's row changes under it; only the TV is written next.
        db.save_usage(20261130, LINE, used(1, 1));
        usage.add(TV, used(1, 0));
        usage.flush(&db);
        let today = db.usage_between(20261130, 20261131);
        assert_eq!((today[TV], today[LINE]), (used(6, 5), used(1, 1)));
    }
}
