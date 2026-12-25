//! The interval walk is where every number in the window comes from, and its
//! failure mode is silent: a wrong rule produces a plausible chart. These
//! fixtures pin the rules that were got wrong at least once.

use battery_log_core::analysis::{
    analyse, dashboard_at, day_start, hw_sleep, local_day, stretch_from_rows, window_summary,
    HwSleep, Sleep,
};
use battery_log_core::model::Sample;
use battery_log_core::store::Store;
use chrono::{Local, TimeZone, Timelike};

fn sample(ts: i64, status: &str, energy_wh: f64) -> Sample {
    Sample {
        ts,
        kind: "tick".into(),
        boot_id: "boot-a".into(),
        status: status.into(),
        capacity: Some((energy_wh / 69.0 * 100.0).round() as i64),
        energy_uwh: Some((energy_wh * 1e6) as i64),
        full_uwh: Some(69_000_000),
        design_uwh: Some(83_000_000),
        power_uw: Some(12_000_000),
        ac: i64::from(status != "Discharging"),
        profile: "balanced".into(),
        source: "sysfs".into(),
        elapsed_s: Some(60),
        slept_s: Some(0),
        displays_on: 1,
        backlight: Some(80.0),
        cpu_busy: Some(10.0),
        ..Default::default()
    }
}

/// The day and minute of the day where a brush starting at `ts` begins. Both
/// come from the one instant: local midnight can fall right after it.
fn brush_at(ts: i64) -> (String, f64) {
    let dt = Local.timestamp_opt(ts, 0).single().unwrap();
    let minute = dt.hour() as f64 * 60.0 + dt.minute() as f64 + dt.second() as f64 / 60.0;
    (local_day(ts), minute)
}

/// A day on which no time zone changes its clocks.
const ORDINARY_DAY: &str = "2026-03-11";

/// Noon on an ordinary local day, where a fixture that must stay on one day
/// starts. A fixed timestamp falls near local midnight in some time zone, and
/// the walk then splits the fixture over two days.
fn local_noon() -> i64 {
    day_start(ORDINARY_DAY) + 12 * 3600
}

/// A discharge at a known rate must come back as that rate.
#[test]
fn measures_the_obvious_discharge() {
    let mut rows = Vec::new();
    // 12 W for an hour: 12 Wh out of the pack, one sample a minute.
    for i in 0..=60 {
        rows.push(sample(
            local_noon() + i * 60,
            "Discharging",
            60.0 - 0.2 * i as f64,
        ));
    }
    let (days, sleeps, _hour, profiles, _disp, _bl, _cpu) = analyse(&rows);
    assert_eq!(days.len(), 1);
    let d = &days[0];
    assert!(
        (d.battery_h - 1.0).abs() < 0.01,
        "battery_h = {}",
        d.battery_h
    );
    assert!(
        (d.drained_wh - 12.0).abs() < 0.05,
        "drained = {}",
        d.drained_wh
    );
    assert!((d.avg_w.unwrap() - 12.0).abs() < 0.1, "avg = {:?}", d.avg_w);
    assert!(sleeps.is_empty());
    assert_eq!(profiles[0].label, "balanced");
}

/// Three samples in the time a slow gauge takes to move once: every other
/// number says "over X on battery", so the still time has to be in all of them
/// or 12 W reads as 36 W by hour and by band (#17). A tick upwards is no drain
/// either, and takes its time with it.
#[test]
fn a_band_averages_the_same_time_as_its_day() {
    let mut rows = Vec::new();
    for i in 0..=180 {
        let mut s = sample(
            local_noon() + i * 20,
            "Discharging",
            60.0 - 0.2 * (i / 3) as f64,
        );
        s.cpu_busy = Some(if i % 3 == 0 { 10.0 } else { 7.0 });
        rows.push(s);
    }
    rows[100].energy_uwh = rows[100].energy_uwh.map(|e| e + 100_000);
    let (days, _sleeps, by_hour, by_profile, by_display, by_backlight, by_cpu) = analyse(&rows);
    let day = &days[0];
    assert!((day.battery_h - 1.0).abs() < 0.01, "{} h", day.battery_h);
    assert!((day.avg_w.unwrap() - 12.1).abs() < 0.05, "{:?}", day.avg_w);
    for bands in [&by_hour, &by_profile, &by_display, &by_backlight, &by_cpu] {
        let band = bands.iter().find(|b| b.avg_w.is_some()).unwrap();
        assert_eq!(
            (band.hours, band.wh, band.avg_w),
            (day.battery_h, day.drained_wh, day.avg_w),
            "band {}",
            band.label
        );
    }
    assert_eq!(day.cpu_busy, Some(8.0));
}

/// Six minutes in which the gauge never moved are time on battery, but not
/// time at 0 W.
#[test]
fn no_measured_drain_is_not_zero_watts() {
    let still = |minute: i64| sample(local_noon() + minute * 60, "Discharging", 60.0);
    let rows: Vec<Sample> = (0..=6).map(still).collect();
    let (days, _sleeps, _by_hour, by_profile, ..) = analyse(&rows);
    let stretch = stretch_from_rows(&rows, rows[0].ts, rows[6].ts);
    assert_eq!((by_profile[0].hours, by_profile[0].avg_w), (0.1, None));
    assert_eq!((days[0].battery_h, days[0].avg_w), (0.1, None));
    assert_eq!((stretch.battery_h, stretch.avg_w), (0.1, None));
}

/// A measured suspend is standby, not time on battery, and its hardware-sleep
/// residency comes from the counter delta.
#[test]
fn a_measured_sleep_is_standby() {
    let before = {
        let mut s = sample(2_000_000, "Discharging", 50.0);
        s.kind = "presleep".into();
        s.hw_sleep_us = Some(0);
        s
    };
    let after = {
        // Four hours later, having lost 1 Wh, of which 3h were hardware sleep.
        let mut s = sample(2_000_000 + 4 * 3600, "Discharging", 49.0);
        s.kind = "resume".into();
        s.slept_s = Some(4 * 3600);
        s.elapsed_s = Some(4 * 3600);
        s.hw_sleep_us = Some(3 * 3600 * 1_000_000);
        s
    };
    let (days, sleeps, ..) = analyse(&[before, after]);
    assert_eq!(sleeps.len(), 1);
    let s = &sleeps[0];
    assert!(s.exact, "boundary samples should mark the sleep exact");
    assert!((s.hours - 4.0).abs() < 0.01);
    assert!((s.drained_wh.unwrap() - 1.0).abs() < 0.01);
    assert!(
        (s.hw_residency.unwrap() - 0.75).abs() < 0.01,
        "residency {:?}",
        s.hw_residency
    );
    assert!(days[0].battery_h < 0.01, "a suspend is not time on battery");
    // The fixture happens to straddle midnight, so read the total, not day one.
    let standby: f64 = days.iter().map(|d| d.standby_wh).sum();
    assert!((standby - 1.0).abs() < 0.01, "standby {standby}");
}

/// A hole of a few minutes with nothing to explain it is not a suspend. Older
/// rows guessed it was, and produced 20 W "standby drain" from a missed tick.
#[test]
fn a_short_unexplained_hole_is_not_a_sleep() {
    let mut a = sample(3_000_000, "Discharging", 40.0);
    let mut b = sample(3_000_000 + 300, "Discharging", 39.8);
    a.slept_s = None;
    a.elapsed_s = None;
    b.slept_s = None;
    b.elapsed_s = None;
    let (_days, sleeps, ..) = analyse(&[a, b]);
    assert!(
        sleeps.is_empty(),
        "a five-minute hole should not be called a suspend"
    );
}

/// upower's seeded rows only exist where the percentage moved, so a wide gap
/// between them says nothing at all -- not sleep, not time on battery.
#[test]
fn seeded_gaps_are_attributed_to_nothing() {
    let mut a = sample(4_000_000, "Discharging", 40.0);
    let mut b = sample(4_000_000 + 6 * 3600, "Discharging", 30.0);
    a.source = "upower".into();
    b.source = "upower".into();
    a.slept_s = None;
    b.slept_s = None;
    a.elapsed_s = None;
    b.elapsed_s = None;
    let (days, sleeps, ..) = analyse(&[a, b]);
    assert!(sleeps.is_empty());
    assert!(
        days.iter().all(|d| d.battery_h < 0.01),
        "seeded gap counted as battery time"
    );
    assert!(
        days.iter().all(|d| d.standby_wh < 0.01),
        "seeded gap counted as standby"
    );
}

/// A different boot id across a hole means the machine was off, which is a
/// different thing from a suspend and must not be averaged in with them.
#[test]
fn a_reboot_is_not_a_suspend() {
    let a = sample(local_noon(), "Discharging", 40.0);
    let mut b = sample(local_noon() + 3600, "Discharging", 39.5);
    b.boot_id = "boot-b".into();
    b.slept_s = Some(0);
    let (days, sleeps, ..) = analyse(&[a, b]);
    assert_eq!(sleeps.len(), 1);
    assert!(sleeps[0].powered_off);
    assert!(days[0].off_h > 0.9, "off time = {}", days[0].off_h);
    assert!(
        days[0].standby_wh < 0.01,
        "a power-off is not standby drain"
    );
}

/// The sampler being restarted is not the machine being asleep. Reading the
/// hole as a suspend produced a "27 W standby drain" from a rebuild.
#[test]
fn a_sampler_restart_is_not_a_sleep() {
    let before = sample(6_000_000, "Discharging", 40.0);
    let mut after = sample(6_000_000 + 16 * 60, "Discharging", 32.9);
    after.kind = "start".into();
    after.slept_s = None;
    after.elapsed_s = None;
    let (days, sleeps, ..) = analyse(&[before, after]);
    assert!(
        sleeps.is_empty(),
        "a sampler restart should not be called a suspend"
    );
    assert!(
        days[0].standby_wh < 0.01,
        "standby = {}",
        days[0].standby_wh
    );
    assert!(
        days[0].battery_h < 0.01,
        "an unobserved hole is not time on battery"
    );
}

/// The pack re-estimates its own full-charge capacity while the machine sleeps,
/// and rebases `energy_now` with it. Subtracting the raw readings then reports
/// a suspend that *gained* 3.4 Wh -- which the old code clamped to "0.00 W
/// standby", the most flattering possible lie. Numbers taken from the real log
/// on 2026-09-08.
#[test]
fn a_recalibration_mid_sleep_does_not_erase_the_drain() {
    let before = {
        let mut s = sample(4_000_000, "Discharging", 65.04);
        s.kind = "presleep".into();
        s.full_uwh = Some(65_090_000);
        s.capacity = Some(100);
        s
    };
    let after = {
        let mut s = sample(4_000_000 + 58_247, "Discharging", 68.45);
        s.kind = "resume".into();
        s.full_uwh = Some(70_300_000); // the firmware moved the ruler
        s.capacity = Some(97);
        s.slept_s = Some(58_247);
        s
    };
    let (_days, sleeps, ..) = analyse(&[before, after]);
    let s = &sleeps[0];
    // 3% of a ~70 Wh pack over 16.2 h is about 0.11 W, not zero and not negative.
    let w = s.watts.expect("a sleep on battery has a knowable drain");
    assert!((w - 0.11).abs() < 0.02, "watts = {w}");
}

/// A suspend that ran on the charger says nothing about standby drain. The
/// honest answer is "not measurable", not "0.00 W" -- and it must not dilute
/// the day's standby average.
#[test]
fn a_sleep_on_ac_reports_nothing_rather_than_zero() {
    let before = {
        let mut s = sample(local_noon(), "Discharging", 53.35);
        s.kind = "presleep".into();
        s
    };
    let after = {
        let mut s = sample(local_noon() + 4_267, "Charging", 53.39);
        s.kind = "resume".into();
        s.slept_s = Some(4_267);
        s
    };
    let (days, sleeps, ..) = analyse(&[before, after]);
    assert!(sleeps[0].on_ac);
    assert!(sleeps[0].watts.is_none(), "watts = {:?}", sleeps[0].watts);
    assert!(days[0].asleep_h > 1.0, "it was still a suspend");
    assert!(
        days[0].standby_w.is_none(),
        "and it must not be averaged in"
    );
}

/// `total_hw_sleep` on this firmware has jumped by exactly 2^32 us across a
/// 71-minute suspend, which reads as 101% of the sleep spent in hardware
/// sleep. Drop anything impossible rather than clamp it.
#[test]
fn an_impossible_residency_is_dropped_not_clamped() {
    let mk = |total: i64, last: Option<i64>| {
        let mut s = sample(6_000_000, "Discharging", 50.0);
        s.hw_sleep_us = Some(total);
        s.last_hw_sleep_us = last;
        s
    };
    let mut before = mk(68_719_476_736, None);
    before.kind = "presleep".into();

    let bogus = {
        let mut s = mk(73_014_444_032, None); // +2^32 us over a 4267 s sleep
        s.ts = 6_000_000 + 4_267;
        s.kind = "resume".into();
        s.slept_s = Some(4_267);
        s
    };
    let (_d, sleeps, ..) = analyse(&[before.clone(), bogus]);
    assert!(
        sleeps[0].hw_residency.is_none(),
        "{:?}",
        sleeps[0].hw_residency
    );

    // September's kernel: the per-suspend count said 698 s while the total
    // moved by 2^32 us. Neither is a measurement when the two disagree.
    let disagreeing = {
        let mut s = mk(73_014_444_032, Some(698_143_532));
        s.ts = 6_000_000 + 4_267;
        s.kind = "resume".into();
        s.slept_s = Some(4_267);
        s
    };
    let (_d, sleeps, ..) = analyse(&[before, disagreeing]);
    assert!(
        sleeps[0].hw_residency.is_none(),
        "{:?}",
        sleeps[0].hw_residency
    );
}

/// One suspend across the kernel's 32-bit wrap: `slept_s` and
/// `last_hw_sleep`, and an LPIT counter that moved by `lpit_s` if given.
fn wrapped_sleep(slept_s: i64, last_us: i64, lpit_s: Option<i64>) -> Vec<Sample> {
    let mut before = sample(7_000_000, "Discharging", 50.0);
    before.kind = "presleep".into();
    before.hw_sleep_us = Some(0);
    before.lpit_residency_us = lpit_s.map(|_| 1_000_000);
    let mut after = sample(7_000_000 + slept_s, "Discharging", 49.0);
    after.kind = "resume".into();
    after.slept_s = Some(slept_s);
    after.hw_sleep_us = Some(last_us);
    after.last_hw_sleep_us = Some(last_us);
    after.lpit_residency_us = lpit_s.map(|s| 1_000_000 + s * 1_000_000);
    vec![before, after]
}

/// A machine that was off spent no time in hardware sleep, and the counters
/// on either side belong to different boots: a long outage would otherwise
/// get back every wrap that fits in it.
#[test]
fn a_power_off_has_no_residency() {
    let mut rows = wrapped_sleep(36_000, 0, None);
    rows[0].kind = "tick".into();
    rows[1].kind = "start".into();
    rows[1].boot_id = "boot-b".into();
    rows[1].slept_s = None;
    rows[1].last_hw_sleep_us = None;
    let (_d, sleeps, ..) = analyse(&rows);
    assert!(sleeps[0].powered_off);
    assert_eq!(sleeps[0].hw_residency, None);
}

/// The kernel truncates hardware sleep to 32 bits of microseconds, so a
/// suspend past 71.6 minutes reads short: this logged one, 40,867 s asleep,
/// came back as 2,177 s (5%). Nine lost wraps fit in it, which makes it 99.9%.
#[test]
fn a_long_suspend_gets_back_the_wraps_the_kernel_dropped() {
    let (_d, sleeps, ..) = analyse(&wrapped_sleep(40_867, 2_177_390_400, None));
    assert_eq!(sleeps[0].hw_residency, Some(1.0));
    assert!(sleeps[0].hw_residency_estimated);
}

/// 0 is the kernel saying the chip never got to deep sleep, and a count past
/// 2^32 us comes from a driver that does not truncate (amd_pmc): neither has
/// wraps to put back.
#[test]
fn nothing_is_put_back_on_zero_or_on_a_full_count() {
    let (_d, sleeps, ..) = analyse(&wrapped_sleep(36_000, 0, None));
    assert_eq!(sleeps[0].hw_residency, Some(0.0));
    assert!(!sleeps[0].hw_residency_estimated);

    let (_d, sleeps, ..) = analyse(&wrapped_sleep(10_800, 5_400_000_000, None));
    assert_eq!(sleeps[0].hw_residency, Some(0.5));
    assert!(!sleeps[0].hw_residency_estimated);
}

/// amd_pmc hands over all 64 bits, and says so with an unlimited
/// `max_hw_sleep`: three hours at 30% is 3,240 s, under one wrap, and stays
/// 30%. intel_pmc_core's limit is its counter's span, and its count of the
/// same sleep gets its wraps back as before.
#[test]
fn only_a_truncating_driver_gets_wraps_back() {
    let with_limit = |limit: i64| {
        let mut rows = wrapped_sleep(10_800, 3_240_000_000, None);
        rows[1].max_hw_sleep_us = Some(limit);
        rows
    };
    let (_d, sleeps, ..) = analyse(&with_limit(i64::MAX));
    assert_eq!(sleeps[0].hw_residency, Some(0.3));
    assert!(!sleeps[0].hw_residency_estimated);

    let (_d, sleeps, ..) = analyse(&with_limit(523_986_009_990));
    assert_eq!(sleeps[0].hw_residency, Some(0.7));
    assert!(sleeps[0].hw_residency_estimated);
}

/// The analysis reads the LPIT counter and the driver's limit back from the
/// store, so a column left out of the insert or read from the wrong place
/// silently turns every residency into an estimate, or AMD's into one.
#[test]
fn the_lpit_counter_and_the_limit_survive_the_store() {
    let store = Store::open_at(std::path::Path::new(":memory:")).unwrap();
    let mut rows = wrapped_sleep(10_800, 5_400_000_000 - (1 << 32), Some(5_400));
    rows[1].max_hw_sleep_us = Some(i64::MAX);
    for row in &rows {
        store.insert(row, &[]).unwrap();
    }
    let back = store.rows(0, i64::MAX).unwrap();
    let lpit: Vec<_> = back.iter().map(|s| s.lpit_residency_us).collect();
    assert_eq!(lpit, [Some(1_000_000), Some(5_401_000_000)]);
    let limits: Vec<_> = back.iter().map(|s| s.max_hw_sleep_us).collect();
    assert_eq!(limits, [None, Some(i64::MAX)]);
}

/// Putting back every wrap that fits assumes a deep sleep. Three hours at
/// half residency would read as 90%; the LPIT counter, which does not wrap,
/// says one wrap was lost, not two.
#[test]
fn the_lpit_counter_says_how_many_wraps_were_lost() {
    let truncated = 5_400_000_000 - (1 << 32);
    let (_d, sleeps, ..) = analyse(&wrapped_sleep(10_800, truncated, Some(5_403)));
    assert_eq!(sleeps[0].hw_residency, Some(0.5));
    assert!(!sleeps[0].hw_residency_estimated);

    let (_d, sleeps, ..) = analyse(&wrapped_sleep(10_800, truncated, None));
    assert_eq!(sleeps[0].hw_residency, Some(0.9));
    assert!(sleeps[0].hw_residency_estimated);

    // Each driver has its own tick length, so LPIT may read a little low.
    let (_d, sleeps, ..) = analyse(&wrapped_sleep(10_800, truncated, Some(5_397)));
    assert_eq!(sleeps[0].hw_residency, Some(0.5));
    assert!(!sleeps[0].hw_residency_estimated);

    // An LPIT count that matches no number of wraps is not trusted.
    let (_d, sleeps, ..) = analyse(&wrapped_sleep(10_800, truncated, Some(7_000)));
    assert_eq!(sleeps[0].hw_residency, Some(0.9));
    assert!(sleeps[0].hw_residency_estimated);
}

/// A suspend that starts before midnight belongs to both days. Charging the
/// whole thing to the first is how 2026-09-07 came back as 32 hours asleep.
#[test]
fn a_sleep_across_midnight_is_split_between_the_days() {
    // 22:00 local to 14:00 the next day: 2 h on the first day, 14 h on the second.
    let start = day_start(ORDINARY_DAY) + 22 * 3600;
    let before = {
        let mut s = sample(start, "Discharging", 60.0);
        s.kind = "presleep".into();
        s
    };
    let after = {
        let mut s = sample(start + 16 * 3600, "Discharging", 58.0);
        s.kind = "resume".into();
        s.slept_s = Some(16 * 3600);
        s
    };
    let (days, sleeps, ..) = analyse(&[before, after]);
    assert_eq!(sleeps.len(), 1, "still one suspend, not two");
    for d in &days {
        assert!(
            d.asleep_h <= 24.0,
            "{} claims {} h asleep",
            d.date,
            d.asleep_h
        );
    }
    let total: f64 = days.iter().map(|d| d.asleep_h).sum();
    assert!((total - 16.0).abs() < 0.01, "total {total}");
    let first = days.iter().find(|d| d.date == ORDINARY_DAY).unwrap();
    assert!(
        (first.asleep_h - 2.0).abs() < 0.01,
        "first day {}",
        first.asleep_h
    );
}

/// The old sampler recorded "Discharging" straight through a gap in which the
/// pack went from 85% to 88%. Whatever that interval was, it was not 0.00 W of
/// standby drain.
#[test]
fn a_gap_that_gained_charge_is_not_zero_watt_standby() {
    let mut a = sample(7_000_000, "Discharging", 58.65);
    let mut b = sample(7_000_000 + 3_660, "Discharging", 60.72);
    a.capacity = Some(85);
    b.capacity = Some(88);
    for s in [&mut a, &mut b] {
        s.slept_s = None;
        s.elapsed_s = None;
    }
    let (days, sleeps, ..) = analyse(&[a, b]);
    assert_eq!(sleeps.len(), 1);
    assert!(sleeps[0].watts.is_none(), "watts = {:?}", sleeps[0].watts);
    assert!(days[0].standby_w.is_none());
}

/// A brushed stretch must agree with the day walk it sits inside: half the
/// hour is half the energy, and an interval straddling the edge of the brush
/// is split by its overlap, not swallowed whole or counted double.
#[test]
fn a_stretch_reads_as_the_fraction_of_the_day_it_covers() {
    let mut rows = Vec::new();
    // 12 W for an hour, one sample a minute.
    for i in 0..=60 {
        rows.push(sample(
            1_000_000 + i * 60,
            "Discharging",
            60.0 - 0.2 * i as f64,
        ));
    }
    let whole = stretch_from_rows(&rows, 1_000_000, 1_000_000 + 3600);
    assert!(
        (whole.drained_wh - 12.0).abs() < 0.05,
        "drained {}",
        whole.drained_wh
    );
    assert!((whole.battery_h - 1.0).abs() < 0.01);
    assert!((whole.avg_w.unwrap() - 12.0).abs() < 0.1);

    let half = stretch_from_rows(&rows, 1_000_000, 1_000_000 + 1800);
    assert!(
        (half.drained_wh - 6.0).abs() < 0.1,
        "drained {}",
        half.drained_wh
    );
    assert!((half.battery_h - 0.5).abs() < 0.01);
}

/// The stretch the user drags across a suspend must call it standby, not
/// draw, exactly as the day view does.
#[test]
fn a_stretch_across_a_suspend_is_standby_not_draw() {
    let mut rows = Vec::new();
    for i in 0..10 {
        rows.push(sample(
            5_000_000 + i * 60,
            "Discharging",
            50.0 - 0.2 * i as f64,
        ));
    }
    rows.push({
        let mut s = sample(5_000_000 + 600, "Discharging", 48.2);
        s.kind = "presleep".into();
        s
    });
    rows.push({
        let mut s = sample(5_000_000 + 600 + 2 * 3600, "Discharging", 47.2);
        s.kind = "resume".into();
        s.slept_s = Some(2 * 3600);
        s.elapsed_s = Some(2 * 3600);
        s
    });
    for i in 1..=10 {
        rows.push(sample(
            5_000_000 + 600 + 2 * 3600 + i * 60,
            "Discharging",
            47.2 - 0.05 * i as f64,
        ));
    }
    let (start, end) = (5_000_000, 5_000_000 + 600 + 2 * 3600 + 600);
    let s = stretch_from_rows(&rows, start, end);
    assert!((s.asleep_h - 2.0).abs() < 0.01, "asleep {}", s.asleep_h);
    // 9 minutes before the suspend, 10 after; the suspend itself is not draw.
    assert!(
        (s.battery_h - 19.0 / 60.0).abs() < 0.02,
        "battery_h {}",
        s.battery_h
    );

    // A brush entirely inside the suspend is all standby and no draw -- the
    // one reading that must not come back as a plausible 0.00 W.
    let mid = stretch_from_rows(&rows, 5_000_000 + 1200, 5_000_000 + 7000);
    assert!(mid.battery_h < 0.001, "battery_h {}", mid.battery_h);
    assert!(mid.drained_wh < 0.001);
    assert!(
        (mid.asleep_h - (7000 - 1200) as f64 / 3600.0).abs() < 0.01,
        "asleep {}",
        mid.asleep_h
    );
}

/// A brush can easily contain no samples at all -- an hour inside a suspend,
/// say -- and it must still read the intervals that bracket it. Regression:
/// the stretch wrapper used to fetch only the rows inside the window, so a
/// mid-suspend brush came back as plausible all-zeros instead of standby.
#[test]
fn a_brush_with_no_rows_inside_still_reads_the_suspend() {
    let path = std::env::temp_dir().join(format!("bl-stretch-test-{}.db", std::process::id()));
    let store = Store::open_at(&path).unwrap();
    let mut rows = Vec::new();
    for i in 0..10 {
        rows.push(sample(
            5_000_000 + i * 60,
            "Discharging",
            50.0 - 0.2 * i as f64,
        ));
    }
    rows.push({
        let mut s = sample(5_000_000 + 600, "Discharging", 48.2);
        s.kind = "presleep".into();
        s
    });
    rows.push({
        let mut s = sample(5_000_000 + 600 + 2 * 3600, "Discharging", 47.2);
        s.kind = "resume".into();
        s.slept_s = Some(2 * 3600);
        s.elapsed_s = Some(2 * 3600);
        s
    });
    for i in 1..=10 {
        rows.push(sample(
            5_000_000 + 600 + 2 * 3600 + i * 60,
            "Discharging",
            47.2 - 0.05 * i as f64,
        ));
    }
    for r in &rows {
        store.insert(r, &[]).unwrap();
    }

    // One brushed hour strictly inside the suspend.
    let mid_ts = 5_000_000 + 1200;
    let (day, from) = brush_at(mid_ts);
    let s = window_summary(&store, &day, from, from + 60.0).unwrap();
    assert!((s.asleep_h - 1.0).abs() < 0.02, "asleep {}", s.asleep_h);
    assert!(s.battery_h < 0.001, "battery_h {}", s.battery_h);
    assert!(s.drained_wh < 0.001);

    // And a brush that starts inside the suspend and ends after it: the sleep
    // part is standby, the part after is draw, neither bleeds into the other.
    let resume_ts = 5_000_000 + 600 + 2 * 3600;
    let (day, from) = brush_at(resume_ts - 1800);
    let s = window_summary(&store, &day, from, from + 60.0).unwrap();
    assert!((s.asleep_h - 0.5).abs() < 0.02, "asleep {}", s.asleep_h);
    assert!(
        (s.battery_h - (10.0 / 60.0)).abs() < 0.02,
        "battery_h {}",
        s.battery_h
    );

    drop(store);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{}", path.display(), suffix));
    }
}

/// With neither intel_pmc_core nor amd_pmc, the kernel's counters and its
/// `max_hw_sleep` stay 0, and a 0 there measures nothing.
#[test]
fn no_driver_no_residency() {
    let mut rows = wrapped_sleep(36_000, 0, None);
    rows[1].max_hw_sleep_us = Some(0);
    let (_d, sleeps, ..) = analyse(&rows);
    assert_eq!(sleeps[0].hw_residency, None);
}

fn sleep_at(hours: f64, residency: f64, estimated: bool) -> Sleep {
    Sleep {
        start: 0,
        end: (hours * 3600.0) as i64,
        hours,
        drained_wh: None,
        watts: None,
        cap_from: None,
        cap_to: None,
        hw_residency: Some(residency),
        hw_residency_estimated: estimated,
        on_ac: true,
        powered_off: false,
        exact: true,
    }
}

/// An estimate cannot read low, so a shallow sleep among long estimated ones
/// would vanish from the figure if they were mixed (#14); the figure weighs
/// by hours and says what it left out.
#[test]
fn hardware_sleep_leaves_out_estimates_and_weighs_by_hours() {
    let shallow = sleep_at(2.0, 0.3, false);
    let short = sleep_at(0.5, 0.9, false);
    let long = sleep_at(10.0, 1.0, true);
    let hw = hw_sleep(&[shallow.clone(), short, long.clone()]).unwrap();
    assert!((hw.share - 0.42).abs() < 1e-9, "{hw:?}");
    assert_eq!(
        (hw.hours, hw.estimated, hw.estimated_hours_left_out),
        (2.5, false, 10.0)
    );
    assert_eq!(
        hw_sleep(&[long]),
        Some(HwSleep {
            share: 1.0,
            hours: 10.0,
            estimated: true,
            estimated_hours_left_out: 0.0
        })
    );
    let blip = sleep_at(0.02, 0.0, false);
    assert_eq!(hw_sleep(&[blip]), None);
    assert_eq!(hw_sleep(&[shallow]).map(|h| h.share), Some(0.3));
}

/// With the sampler stopped, the last row's charge and watts read as current
/// unless the dashboard says how old they are, also when the log ends before
/// the range it was asked for (#18).
#[test]
fn the_dashboard_says_how_old_the_last_sample_is() {
    let now = local_noon();
    let day = 86_400;
    let last_sample = |age_s: i64, kind: &str| {
        let store = Store::open_at(std::path::Path::new(":memory:")).unwrap();
        let mut row = sample(now - age_s, "Discharging", 40.0);
        row.kind = kind.into();
        store.insert(&row, &[]).unwrap();
        let last = dashboard_at(&store, now, 8, 1)
            .unwrap()
            .last_sample
            .unwrap();
        assert_eq!((last.ts, last.age_s), (row.ts, age_s));
        (last.stale, last.presleep)
    };
    assert_eq!(last_sample(0, "tick"), (false, false));
    assert_eq!(last_sample(60, "tick"), (false, false));
    assert_eq!(last_sample(day, "tick"), (true, false));
    assert_eq!(last_sample(10 * day, "tick"), (true, false));
    assert_eq!(last_sample(8 * 3600, "presleep"), (true, true));

    let empty = Store::open_at(std::path::Path::new(":memory:")).unwrap();
    assert_eq!(dashboard_at(&empty, now, 8, 1).unwrap().last_sample, None);
}

/// A row written while the clock ran ahead stays the newest until its time
/// comes. Taken as the last sample, it hides a stopped sampler for as long,
/// and gives its charge as the present one (#18).
#[test]
fn a_row_from_the_future_is_not_the_last_sample() {
    let now = local_noon();
    let store = Store::open_at(std::path::Path::new(":memory:")).unwrap();
    let past = sample(now - 86_400, "Discharging", 40.0);
    for row in [&past, &sample(now + 7200, "Discharging", 60.0)] {
        store.insert(row, &[]).unwrap();
    }
    let d = dashboard_at(&store, now, 8, 1).unwrap();
    let last = d.last_sample.unwrap();
    assert_eq!((last.ts, last.stale), (past.ts, true));
    assert_eq!(d.battery.unwrap().capacity, past.capacity);
    assert_eq!(d.days.len(), 1);
}

/// "Last 7 days" is seven dates, not 168 hours over eight of them, in the
/// window as in `battery-log status` (#19). The suspend the first of them
/// starts in began the evening before, and its hours after midnight count.
#[test]
fn a_range_of_days_is_that_many_dates() {
    let store = Store::open_at(std::path::Path::new(":memory:")).unwrap();
    let at = |date: i64, hour: i64| day_start(&format!("2026-03-{date:02}")) + hour * 3600;
    let mut rows = Vec::new();
    // Half an hour at 12 W from noon on each of eight dates: 6 Wh.
    for date in 4..=11 {
        for minute in 0..=30 {
            let energy = 60.0 - 0.2 * minute as f64;
            let mut s = sample(at(date, 12) + minute * 60, "Discharging", energy);
            if minute == 0 {
                s.kind = "start".into();
            }
            rows.push(s);
        }
    }
    let mut asleep = sample(at(4, 22), "Discharging", 54.0);
    asleep.kind = "presleep".into();
    let mut awake = sample(at(5, 7), "Discharging", 53.0);
    awake.kind = "resume".into();
    awake.slept_s = Some(awake.ts - asleep.ts);
    rows.extend([asleep, awake]);
    for row in &rows {
        store.insert(row, &[]).unwrap();
    }

    let d = dashboard_at(&store, at(11, 15), 7, 14).unwrap();
    let dates: Vec<&str> = d.days.iter().map(|x| &*x.date).collect();
    assert_eq!((dates.len(), dates[0]), (7, "2026-03-05"));
    assert_eq!(d.curve.keys().collect::<Vec<_>>(), dates);
    let used: f64 = d.days.iter().map(|x| x.drained_wh).sum();
    assert!((used - 42.0).abs() < 0.05, "{used} Wh");
    assert_eq!(d.days[0].asleep_h, 7.0);
    assert_eq!(d.sleeps.len(), 1);
}

/// Rows `minute`s after the ordinary day's midnight, one a minute from
/// `first` to `last`, the first of them of `kind`.
fn rows_between(first: i64, last: i64, kind: &str) -> Vec<Sample> {
    let midnight = day_start(ORDINARY_DAY);
    let mut rows: Vec<Sample> = (first..=last)
        .map(|minute| sample(midnight + minute * 60, "Discharging", 50.0))
        .collect();
    rows[0].kind = kind.into();
    rows
}

fn unaccounted_h(rows: &[Sample], date: &str) -> f64 {
    let days = analyse(rows).0;
    days.iter().find(|d| d.date == date).unwrap().unaccounted_h
}

/// The hours asleep before the day's first row used to be taken off the
/// outage, so a day that began asleep looked complete.
#[test]
fn an_outage_shows_on_a_day_that_began_asleep() {
    let mut rows = rows_between(-60, -60, "presleep");
    rows.extend(rows_between(420, 720, "resume"));
    rows[1].slept_s = Some(8 * 3600);
    rows.extend(rows_between(900, 1380, "start"));
    assert_eq!(unaccounted_h(&rows, ORDINARY_DAY), 3.0);
}

#[test]
fn an_outage_across_midnight_shows_on_both_days() {
    let mut rows = rows_between(1200, 1320, "tick");
    rows.extend(rows_between(1560, 1600, "start"));
    assert_eq!(unaccounted_h(&rows, ORDINARY_DAY), 2.0);
    assert_eq!(unaccounted_h(&rows, "2026-03-12"), 2.0);
}

/// A resume row three hours after the presleep one, with one hour slept: the
/// other two are unaccounted, in the day and in a stretch brushed over it.
#[test]
fn the_hours_around_a_measured_suspend_show_as_unaccounted() {
    let mut rows = rows_between(600, 600, "presleep");
    rows.extend(rows_between(780, 800, "resume"));
    rows[1].slept_s = Some(3600);
    assert_eq!(unaccounted_h(&rows, ORDINARY_DAY), 2.0);
    let (from, to) = (rows[0].ts, rows[1].ts);
    let whole = stretch_from_rows(&rows, from, to);
    assert_eq!((whole.unaccounted_h, whole.asleep_h), (2.0, 1.0));
    let before_the_sleep = stretch_from_rows(&rows, from, to - 2 * 3600);
    assert_eq!(before_the_sleep.unaccounted_h, 1.0);
    let end_of_the_sleep = stretch_from_rows(&rows, to - 1800, to);
    assert_eq!(end_of_the_sleep.unaccounted_h, 0.0);
}
