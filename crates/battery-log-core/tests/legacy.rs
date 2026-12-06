//! The Python sampler's log is adopted by the app's own store and by nothing
//! else: a store opened at an explicit path, as every other test does, must
//! never read the user's real history.
//!
//! This file holds a single test because it points HOME at a scratch folder,
//! and every test thread in one binary shares the process environment.

use std::fs;
use std::path::{Path, PathBuf};

use battery_log_core::store::Store;
use rusqlite::{params, Connection};

/// Removes the scratch HOME even when an assert fails.
struct ScratchHome(PathBuf);

impl Drop for ScratchHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Adds `n` rows a minute apart from `first_ts` to a stand-in for the Python
/// sampler's `battery.db`, with only the columns `adopt_legacy` reads.
fn add_legacy_rows(path: &Path, first_ts: i64, n: i64) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS samples (
             ts INTEGER PRIMARY KEY, status TEXT NOT NULL, capacity INTEGER,
             energy_uwh INTEGER, full_uwh INTEGER, design_uwh INTEGER,
             power_uw INTEGER, voltage_uv INTEGER, cycles INTEGER,
             ac INTEGER NOT NULL, profile TEXT, source TEXT)",
    )
    .unwrap();
    for i in 0..n {
        conn.execute(
            "INSERT INTO samples VALUES (?1, 'Discharging', 50, 34500000, 69000000,
                 83000000, 12000000, 12000000, 100, 0, 'balanced', 'sysfs')",
            params![first_ts + i * 60],
        )
        .unwrap();
    }
}

fn sample_count(store: &Store) -> i64 {
    store
        .conn
        .query_row("SELECT COUNT(*) FROM samples", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn only_the_apps_own_store_adopts_the_legacy_log() {
    let home =
        ScratchHome(std::env::temp_dir().join(format!("bl-legacy-test-{}", std::process::id())));
    let state = home.0.join(".local/state");
    fs::create_dir_all(&state).unwrap();
    let legacy = state.join("battery.db");
    let legacy_rows = 3;
    add_legacy_rows(&legacy, 1_000_000, legacy_rows);
    std::env::set_var("HOME", &home.0);
    std::env::remove_var("XDG_STATE_HOME");

    let elsewhere = Store::open_at(&home.0.join("elsewhere.db")).unwrap();
    assert_eq!(
        sample_count(&elsewhere),
        0,
        "open_at adopted {}",
        legacy.display()
    );
    drop(elsewhere);

    let app = Store::open().unwrap();
    assert_eq!(sample_count(&app), legacy_rows);
    drop(app);

    // Adoption is one-time: rows the old log gains later stay out.
    add_legacy_rows(&legacy, 2_000_000, 1);
    let reopened = Store::open().unwrap();
    assert_eq!(sample_count(&reopened), legacy_rows);
}
