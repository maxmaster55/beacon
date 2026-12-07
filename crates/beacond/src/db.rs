//! What Beacon adds to the shared database: known devices, traffic history,
//! data used per day and earlier configurations.
//!
//! All SQL lives here and in `beacon_kit::db`.

pub use beacon_kit::db::Db;
use std::collections::HashMap;

use beacon_proto::net::{HistoryPoint, Revision, Used};
use beacon_proto::Range;
use rusqlite::{params, OptionalExtension};

/// Schema changes, applied in order. Append; never edit one that has shipped.
pub const MIGRATIONS: &[&str] = &[
    concat!(
        beacon_kit::base_schema!(),
        "
    CREATE TABLE devices (
        mac TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        hostname TEXT NOT NULL,
        ip TEXT NOT NULL,
        first_seen INTEGER NOT NULL,
        last_seen INTEGER NOT NULL,
        seen INTEGER NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE samples (
        time INTEGER PRIMARY KEY,
        down REAL NOT NULL,
        up REAL NOT NULL,
        latency REAL,
        devices REAL NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE revisions (
        id INTEGER PRIMARY KEY,
        time INTEGER NOT NULL,
        note TEXT NOT NULL,
        config TEXT NOT NULL
    );
"
    ),
    "
    CREATE TABLE usage (
        day INTEGER NOT NULL,     -- local date as YYYYMMDD
        who TEXT NOT NULL,        -- hardware address, or 'line'
        down INTEGER NOT NULL,
        up INTEGER NOT NULL,
        PRIMARY KEY (day, who)
    ) WITHOUT ROWID;
",
    "
    ALTER TABLE devices ADD COLUMN addresses TEXT NOT NULL DEFAULT '';  -- space-separated, newest first
    ALTER TABLE devices ADD COLUMN client_id TEXT NOT NULL DEFAULT '';
",
];

const KEEP_SAMPLES_SECS: u64 = 8 * 86_400;
const KEEP_REVISIONS: i64 = 50;
/// How many points a history chart gets, whatever its range.
const HISTORY_POINTS: u64 = 120;

/// What is remembered about a device between runs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stored {
    /// The address it was first seen with. Rules and the page know it by
    /// this, even after it moves to another.
    pub mac: String,
    /// Every address it has used, the one in use now first.
    pub addresses: Vec<String>,
    /// DHCP client id, kept when it tells the device apart better than its
    /// address does.
    pub client_id: String,
    /// The name the person gave it, or empty.
    pub name: String,
    pub hostname: String,
    pub ip: String,
    pub first_seen: u64,
    pub last_seen: u64,
    /// The person has looked at it.
    pub seen: bool,
}

/// Beacon's own tables.
pub trait Store {
    fn devices(&self) -> Vec<Stored>;
    fn save_device(&self, device: &Stored);
    fn forget_device(&self, mac: &str);
    fn add_sample(&self, point: &HistoryPoint);
    fn history(&self, range: Range, now: u64) -> Vec<HistoryPoint>;
    fn add_revision(&self, time: u64, note: &str, config: &str);
    fn revisions(&self) -> Vec<Revision>;
    fn revision(&self, id: u64) -> Option<String>;
    /// Sets what `who` used on `day` (YYYYMMDD) to these totals.
    fn save_usage(&self, day: u32, who: &str, used: Used);
    /// What each used from day `from` up to, not including, day `to`.
    fn usage_between(&self, from: u32, to: u32) -> HashMap<String, Used>;
    /// Forgets the days before `day`.
    fn prune_usage(&self, day: u32);
}

impl Store for Db {
    fn devices(&self) -> Vec<Stored> {
        self.run("read devices", |c| {
            let mut statement = c.prepare(
                "SELECT mac, name, hostname, ip, first_seen, last_seen, seen, addresses, client_id FROM devices",
            )?;
            let rows = statement.query_map([], |row| {
                let addresses: String = row.get(7)?;
                Ok(Stored {
                    mac: row.get(0)?,
                    addresses: addresses.split_whitespace().map(str::to_owned).collect(),
                    client_id: row.get(8)?,
                    name: row.get(1)?,
                    hostname: row.get(2)?,
                    ip: row.get(3)?,
                    first_seen: row.get(4)?,
                    last_seen: row.get(5)?,
                    seen: row.get(6)?,
                })
            })?;
            rows.collect()
        })
        .unwrap_or_default()
    }

    fn save_device(&self, d: &Stored) {
        self.run("save device", |c| {
            c.execute(
                "INSERT INTO devices (mac, name, hostname, ip, first_seen, last_seen, seen, addresses, client_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT (mac) DO UPDATE SET name = excluded.name, hostname = excluded.hostname,
                     ip = excluded.ip, first_seen = MIN(first_seen, excluded.first_seen),
                     last_seen = excluded.last_seen,
                     seen = excluded.seen, addresses = excluded.addresses, client_id = excluded.client_id",
                params![
                    d.mac,
                    d.name,
                    d.hostname,
                    d.ip,
                    d.first_seen,
                    d.last_seen,
                    d.seen,
                    d.addresses.join(" "),
                    d.client_id
                ],
            )
        });
    }

    fn forget_device(&self, mac: &str) {
        self.run("forget device", |c| {
            c.execute("DELETE FROM devices WHERE mac = ?1", [mac])
        });
    }

    fn add_sample(&self, p: &HistoryPoint) {
        self.run("add sample", |c| {
            c.execute(
                "INSERT OR REPLACE INTO samples (time, down, up, latency, devices)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![p.time, p.down, p.up, p.latency_ms, p.devices],
            )?;
            c.execute(
                "DELETE FROM samples WHERE time < ?1",
                [p.time.saturating_sub(KEEP_SAMPLES_SECS)],
            )
        });
    }

    /// The last `range` up to `now`, averaged into evenly spaced buckets.
    fn history(&self, range: Range, now: u64) -> Vec<HistoryPoint> {
        let bucket = (range.seconds() / HISTORY_POINTS).max(1);
        self.run("read history", |c| {
            let mut statement = c.prepare(
                "SELECT (time / ?1) * ?1, AVG(down), AVG(up), AVG(latency), AVG(devices)
                 FROM samples WHERE time > ?2 GROUP BY 1 ORDER BY 1",
            )?;
            let rows = statement.query_map(
                params![bucket, now.saturating_sub(range.seconds())],
                |row| {
                    Ok(HistoryPoint {
                        time: row.get(0)?,
                        down: row.get(1)?,
                        up: row.get(2)?,
                        latency_ms: row.get(3)?,
                        devices: row.get(4)?,
                    })
                },
            )?;
            rows.collect()
        })
        .unwrap_or_default()
    }

    fn add_revision(&self, time: u64, note: &str, config: &str) {
        self.run("add revision", |c| {
            c.execute(
                "INSERT INTO revisions (time, note, config) VALUES (?1, ?2, ?3)",
                params![time, note, config],
            )?;
            c.execute(
                "DELETE FROM revisions WHERE id <= (SELECT MAX(id) FROM revisions) - ?1",
                [KEEP_REVISIONS],
            )
        });
    }

    /// Newest first.
    fn revisions(&self) -> Vec<Revision> {
        self.run("read revisions", |c| {
            let mut statement =
                c.prepare("SELECT id, time, note FROM revisions ORDER BY id DESC")?;
            let rows = statement.query_map([], |row| {
                Ok(Revision {
                    id: row.get(0)?,
                    time: row.get(1)?,
                    note: row.get(2)?,
                })
            })?;
            rows.collect()
        })
        .unwrap_or_default()
    }

    fn revision(&self, id: u64) -> Option<String> {
        self.run("read revision", |c| {
            c.query_row("SELECT config FROM revisions WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()
        })
        .flatten()
    }

    fn save_usage(&self, day: u32, who: &str, used: Used) {
        self.run("save usage", |c| {
            c.execute(
                "INSERT INTO usage (day, who, down, up) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (day, who) DO UPDATE SET down = excluded.down, up = excluded.up",
                params![day, who, used.down, used.up],
            )
        });
    }

    fn usage_between(&self, from: u32, to: u32) -> HashMap<String, Used> {
        self.run("read usage", |c| {
            let mut statement = c.prepare(
                "SELECT who, SUM(down), SUM(up) FROM usage WHERE day >= ?1 AND day < ?2 GROUP BY who",
            )?;
            let rows = statement.query_map([from, to], |row| {
                Ok((
                    row.get(0)?,
                    Used {
                        down: row.get(1)?,
                        up: row.get(2)?,
                    },
                ))
            })?;
            rows.collect()
        })
        .unwrap_or_default()
    }

    fn prune_usage(&self, day: u32) {
        self.run("prune usage", |c| {
            c.execute("DELETE FROM usage WHERE day < ?1", [day])
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_are_saved_updated_and_forgotten() {
        let db = Db::in_memory(MIGRATIONS);
        let mut device = Stored {
            mac: "aa:bb:cc:00:11:22".into(),
            hostname: "tv".into(),
            ip: "192.168.1.42".into(),
            first_seen: 10,
            last_seen: 10,
            ..Stored::default()
        };
        db.save_device(&device);
        device.name = "Living-room TV".into();
        device.first_seen = 99;
        device.seen = true;
        db.save_device(&device);
        let stored = db.devices();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].name, "Living-room TV");
        // When it was first seen never changes.
        assert_eq!(stored[0].first_seen, 10);
        assert!(stored[0].seen);
        assert!(stored[0].addresses.is_empty());
        device.addresses = vec!["da:00:00:00:00:02".into(), "aa:bb:cc:00:11:22".into()];
        device.client_id = "ff:00:01".into();
        db.save_device(&device);
        let stored = db.devices();
        assert_eq!(stored[0].addresses, device.addresses);
        assert_eq!(stored[0].client_id, "ff:00:01");
        db.forget_device(&device.mac);
        assert!(db.devices().is_empty());
    }

    #[test]
    fn revisions_come_back_newest_first() {
        let db = Db::in_memory(MIGRATIONS);
        db.add_revision(1, "first", "{}");
        db.add_revision(2, "second", "{\"a\":1}");
        let list = db.revisions();
        assert_eq!(list[0].note, "second");
        assert_eq!(db.revision(list[0].id).as_deref(), Some("{\"a\":1}"));
        assert_eq!(db.revision(999), None);
    }

    #[test]
    fn usage_is_kept_per_day_and_summed_over_a_period() {
        let db = Db::in_memory(MIGRATIONS);
        let used = |down, up| Used { down, up };
        db.save_usage(20261130, "line", used(10, 1));
        // Saving today again replaces it: the totals are absolute.
        db.save_usage(20261130, "line", used(30, 3));
        db.save_usage(20261201, "line", used(5, 5));
        db.save_usage(20261201, "aa:bb:cc:00:11:22", used(4, 2));
        db.save_usage(20261217, "line", used(100, 100));
        let period = db.usage_between(20261130, 20261217);
        assert_eq!(period["line"], used(35, 8));
        assert_eq!(period["aa:bb:cc:00:11:22"], used(4, 2));
        assert_eq!(db.usage_between(20261201, 20261202).len(), 2);
        db.prune_usage(20261201);
        assert_eq!(db.usage_between(0, u32::MAX)["line"], used(105, 105));
    }

    #[test]
    fn history_is_bucketed() {
        let db = Db::in_memory(MIGRATIONS);
        let now = 1_000_000;
        for i in 0..360u64 {
            db.add_sample(&HistoryPoint {
                time: now - 3_600 + i * 10 + 10,
                down: 50.0,
                up: 5.0,
                latency_ms: (i % 2 == 0).then_some(12.0),
                devices: 9.0,
            });
        }
        let points = db.history(Range::Hour, now);
        assert!((119..=121).contains(&points.len()));
        assert!((points[5].down - 50.0).abs() < 0.01 && points[5].latency_ms == Some(12.0));
    }
}
