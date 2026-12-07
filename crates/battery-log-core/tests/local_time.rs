//! Days and brushed minutes are read off the local wall clock, which UTC, and
//! most days of any zone, cannot tell apart from seconds since midnight. This
//! binary pins its own zones, and holds one test because it sets `TZ`.

use battery_log_core::analysis::{analyse, day_bounds, window_summary};
use battery_log_core::model::Sample;
use battery_log_core::store::Store;
use chrono::{TimeZone, Utc};

fn utc(month: u32, day: u32, hour: u32, minute: u32) -> i64 {
    Utc.with_ymd_and_hms(2026, month, day, hour, minute, 0)
        .unwrap()
        .timestamp()
}

fn brushed(store: &Store, date: &str, from_hm: (u32, u32), to_hm: (u32, u32)) -> (i64, i64) {
    let minutes = |(h, m): (u32, u32)| f64::from(h * 60 + m);
    let s = window_summary(store, date, minutes(from_hm), minutes(to_hm)).unwrap();
    (s.start, s.end)
}

#[test]
fn the_wall_clock_is_followed_across_clock_changes() {
    let path = std::env::temp_dir().join(format!("bl-local-time-{}.db", std::process::id()));
    let store = Store::open_at(&path).unwrap();

    // Lisbon skips 01:00-02:00 on 29 March and repeats it on 25 October.
    std::env::set_var("TZ", "Europe/Lisbon");
    assert_eq!(
        brushed(&store, "2026-03-29", (10, 0), (11, 0)),
        (utc(3, 29, 9, 0), utc(3, 29, 10, 0))
    );
    assert_eq!(
        brushed(&store, "2026-10-25", (10, 0), (11, 0)),
        (utc(10, 25, 10, 0), utc(10, 25, 11, 0))
    );
    // A skipped time is the moment the clock jumped.
    assert_eq!(
        brushed(&store, "2026-03-29", (1, 30), (3, 0)),
        (utc(3, 29, 1, 0), utc(3, 29, 2, 0))
    );
    // The chart draws both passes of a repeated hour on top of each other, so
    // a brush over it takes both.
    assert_eq!(
        brushed(&store, "2026-10-25", (1, 0), (2, 0)),
        (utc(10, 25, 0, 0), utc(10, 25, 2, 0))
    );
    // A brush that ends where the repeated hour begins takes none of it.
    assert_eq!(
        brushed(&store, "2026-10-25", (0, 0), (1, 0)),
        (utc(10, 24, 23, 0), utc(10, 25, 0, 0))
    );
    // The end of the day, on a 23-hour day and a 25-hour one.
    assert_eq!(
        day_bounds("2026-03-29"),
        (utc(3, 29, 0, 0), utc(3, 29, 23, 0))
    );
    assert_eq!(
        day_bounds("2026-10-25"),
        (utc(10, 24, 23, 0), utc(10, 26, 0, 0))
    );

    // The Azores repeat 00:00-01:00 on 25 October, so that day starts at the
    // first of its two midnights and the 24th ends there. A new thread for
    // each zone from here, because chrono caches it per thread.
    std::env::set_var("TZ", "Atlantic/Azores");
    std::thread::spawn(|| {
        let store = Store::open_at(std::path::Path::new(":memory:")).unwrap();
        assert_eq!(day_bounds("2026-10-25").0, utc(10, 25, 0, 0));
        assert_eq!(
            brushed(&store, "2026-10-24", (23, 0), (24, 0)),
            (utc(10, 24, 23, 0), utc(10, 25, 0, 0))
        );
    })
    .join()
    .unwrap();

    // Havana changes its clocks at midnight, so 8 March has no 00:00.
    std::env::set_var("TZ", "America/Havana");
    std::thread::spawn(|| {
        assert_eq!(day_bounds("2026-03-08").0, utc(3, 8, 5, 0));

        // Two hours of suspend, one each side of the missing midnight.
        let before = Sample {
            ts: utc(3, 8, 4, 0),
            kind: "presleep".into(),
            ..Default::default()
        };
        let after = Sample {
            ts: utc(3, 8, 6, 0),
            kind: "resume".into(),
            slept_s: Some(2 * 3600),
            ..Default::default()
        };
        let days = analyse(&[before, after]).0;
        let asleep: Vec<(&str, f64)> = days.iter().map(|d| (&*d.date, d.asleep_h)).collect();
        assert_eq!(asleep, [("2026-03-07", 1.0), ("2026-03-08", 1.0)]);
    })
    .join()
    .unwrap();

    drop(store);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{}", path.display(), suffix));
    }
}
