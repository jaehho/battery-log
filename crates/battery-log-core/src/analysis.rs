//! Turning rows into the numbers the dashboard shows.
//!
//! Everything is an attribute of the *interval between* two samples, not of a
//! sample: energy drained, time on battery, time asleep. The daemon writes a
//! sample on either side of a suspend, so a sleep is usually one clean
//! interval; where it is not (an old row, a crash, a hard power-off) the
//! `slept_s` field still says how much of the interval was suspended.

use std::collections::BTreeMap;

use chrono::{Days, Local, NaiveDate, NaiveDateTime, Offset, TimeDelta, TimeZone, Timelike};
use serde::Serialize;

use crate::daemon::ON_AC_S;
use crate::model::{Kind, ProcDelta, Sample};
use crate::store::Store;

/// Where the daemon measured the suspend directly, anything over a minute is a
/// real sleep.
const MEASURED_SLEEP_S: i64 = 60;
/// Where it did not -- old rows, a crash, a killed daemon -- a sleep has to be
/// inferred from the hole, and a hole this small is as likely to be a missed
/// sample as a suspend. Guessing on those is what produced 20 W "standby".
const INFERRED_GAP_S: i64 = 600;
const MINUTES_PER_DAY: f64 = 1440.0;
/// A last sample older than this is no longer the present: the sampler has
/// missed several in a row, even at its slowest.
const STALE_AFTER_S: i64 = 5 * ON_AC_S as i64;

#[derive(Debug, Default, Clone, Serialize)]
pub struct DayAgg {
    pub date: String,
    pub awake_h: f64,
    pub battery_h: f64,
    pub asleep_h: f64,
    pub off_h: f64,
    /// Time inside the day that no interval could be attributed to anything --
    /// the sampler was down, or the rows on either side are too coarse to read.
    pub unaccounted_h: f64,
    pub drained_wh: f64,
    pub charged_wh: f64,
    /// Wh lost across the sleeps whose drain was actually measurable, and the
    /// hours of *those* sleeps. Sleeps spent on AC are not divided into.
    pub standby_wh: f64,
    pub standby_h: f64,
    pub avg_w: Option<f64>,
    pub standby_w: Option<f64>,
    /// The day leans on upower's seeded rows, which only recorded a sample when
    /// the percentage changed. Its numbers are an estimate, not a measurement.
    pub estimated: bool,
    pub min_cap: Option<i64>,
    pub max_cap: Option<i64>,
    pub full_wh: Option<f64>,
    pub cycles: Option<i64>,
    /// Mean backlight while on battery, 0-100.
    pub backlight: Option<f64>,
    /// Mean CPU busy while on battery.
    pub cpu_busy: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Sleep {
    pub start: i64,
    pub end: i64,
    pub hours: f64,
    /// `None` when the drain is not knowable -- the machine was on AC, or the
    /// pack recalibrated mid-sleep. Zero would be a claim; this is not one.
    pub drained_wh: Option<f64>,
    pub watts: Option<f64>,
    pub cap_from: Option<i64>,
    pub cap_to: Option<i64>,
    /// Share of the sleep the platform spent in real hardware sleep. `None`
    /// when the kernel does not report it; near zero means s2idle stayed awake.
    pub hw_residency: Option<f64>,
    /// `hw_residency` adds back wraps of the kernel's 32-bit count that no
    /// counter confirmed, on the assumption that the sleep was deep.
    pub hw_residency_estimated: bool,
    /// The machine was plugged in for some of this, so nothing about standby
    /// drain can be read off it.
    pub on_ac: bool,
    /// The machine was off, not suspended (a different boot).
    pub powered_off: bool,
    /// Both ends were recorded at the suspend boundary, so the numbers are exact.
    pub exact: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Bucket {
    pub label: String,
    pub avg_w: Option<f64>,
    pub hours: f64,
    pub wh: f64,
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct Curve {
    pub t: Vec<f64>,
    pub cap: Vec<Option<i64>>,
    pub w: Vec<Option<f64>>,
    pub cpu: Vec<Option<f64>>,
    /// 0 idle, 1 on battery, 2 charging, 3 on AC
    pub state: Vec<u8>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BatteryNow {
    pub model: String,
    pub capacity: Option<i64>,
    pub status: String,
    pub power_w: Option<f64>,
    pub profile: String,
    pub full_wh: Option<f64>,
    pub design_wh: Option<f64>,
    pub health: Option<f64>,
    pub cycles: Option<i64>,
    pub runtime_h: Option<f64>,
    pub backlight: Option<f64>,
    pub displays_on: i64,
    pub external_displays: i64,
    pub cpu_busy: Option<f64>,
    pub temp_c: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LogInfo {
    pub samples: i64,
    pub since: Option<String>,
    pub bytes: u64,
    pub seeded: i64,
}

/// The newest row of the log that is not in the future, however old it is.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LastSample {
    pub ts: i64,
    pub age_s: i64,
    /// Too old for its readings to be shown as the current ones.
    pub stale: bool,
    /// Taken as the machine went to sleep. The next one is written at once on
    /// resume, so this explains an old row for a few seconds at most: past
    /// that the sampler has stopped, whatever the suspend.
    pub presleep: bool,
}

impl LastSample {
    fn at(row: &Sample, now: i64) -> LastSample {
        let age_s = now - row.ts;
        LastSample {
            ts: row.ts,
            age_s,
            stale: age_s > STALE_AFTER_S,
            presleep: row.kind == Kind::PreSleep.as_str(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Dashboard {
    pub generated: i64,
    pub range_days: i64,
    /// What `last_sample` read, which can be older than the range.
    pub battery: Option<BatteryNow>,
    pub last_sample: Option<LastSample>,
    pub days: Vec<DayAgg>,
    pub curve: BTreeMap<String, Curve>,
    pub sleeps: Vec<Sleep>,
    /// The hardware-sleep figure the window and `battery-log status` show.
    pub hw_sleep: Option<HwSleep>,
    pub by_hour: Vec<Bucket>,
    pub by_profile: Vec<Bucket>,
    pub by_display: Vec<Bucket>,
    pub by_backlight: Vec<Bucket>,
    pub by_cpu: Vec<Bucket>,
    pub top_procs: Vec<ProcDelta>,
    pub log: LogInfo,
}

/// How much of its suspends the platform spent in hardware sleep, weighted by
/// hours, as one figure.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HwSleep {
    pub share: f64,
    /// The hours of suspend the share is taken over.
    pub hours: f64,
    /// Nothing was measured, so the share is taken over estimates.
    pub estimated: bool,
    /// Hours of estimated residency left out of a measured share.
    pub estimated_hours_left_out: f64,
}

/// Suspends shorter than this (three minutes) are left out of the
/// hardware-sleep figure: their few seconds of rounding would weigh as much as
/// their length.
pub const SUMMARY_MIN_SLEEP_H: f64 = 0.05;

/// The hardware-sleep share over measured suspends only: an estimate puts back
/// every wrap that fits in its suspend, so it cannot come out low, and
/// averaged in it would hide a suspend that slept shallow (#14). With nothing
/// measured, the share over the estimates, marked as such. Weighted by hours:
/// a 16-hour sleep at 7% and a 20-minute one at 90% do not average to half.
pub fn hw_sleep(sleeps: &[Sleep]) -> Option<HwSleep> {
    let (estimated, measured): (Vec<&Sleep>, Vec<&Sleep>) = sleeps
        .iter()
        .filter(|s| !s.powered_off && s.hours > SUMMARY_MIN_SLEEP_H && s.hw_residency.is_some())
        .partition(|s| s.hw_residency_estimated);
    let hours = |set: &[&Sleep]| set.iter().map(|s| s.hours).sum::<f64>();
    let only_estimates = measured.is_empty();
    let used = if only_estimates {
        &estimated
    } else {
        &measured
    };
    let used_hours = hours(used);
    (used_hours > 0.0).then(|| HwSleep {
        share: used
            .iter()
            .flat_map(|s| s.hw_residency.map(|r| r * s.hours))
            .sum::<f64>()
            / used_hours,
        hours: used_hours,
        estimated: only_estimates,
        estimated_hours_left_out: if only_estimates {
            0.0
        } else {
            hours(&estimated)
        },
    })
}

/// The local calendar day a timestamp falls in.
pub fn local_day(ts: i64) -> String {
    day_of(ts)
}

fn day_of(ts: i64) -> String {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

fn minutes_of(ts: i64) -> f64 {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|d| d.hour() as f64 * 60.0 + d.minute() as f64 + d.second() as f64 / 60.0)
        .unwrap_or(0.0)
}

/// The instant the local clock reads `minutes` past the midnight that starts
/// `date`, which on a day the clocks change is not that many minutes after it.
/// `pick` chooses between the two instants of a repeated time. A skipped time
/// resolves to the first one that exists.
fn wall_clock(date: NaiveDate, minutes: f64, pick: fn(i64, i64) -> i64) -> Option<i64> {
    let wanted = date.and_hms_opt(0, 0, 0)? + TimeDelta::seconds((minutes * 60.0) as i64);
    (0..=MINUTES_PER_DAY as i64).find_map(|late| {
        instants_reading(wanted + TimeDelta::minutes(late))
            .into_iter()
            .flatten()
            .reduce(pick)
    })
}

/// Where a brush that ends at `minutes` stops. It takes the second pass of a
/// repeated hour only if it covers some of that hour: ending where the hour
/// begins, it stops at the first instant that reads so.
fn brush_end(date: NaiveDate, minutes: f64) -> Option<i64> {
    let end = date.and_hms_opt(0, 0, 0)? + TimeDelta::seconds((minutes * 60.0) as i64);
    let just_before = instants_reading(end - TimeDelta::seconds(1));
    let repeated = just_before.iter().flatten().count() == 2;
    wall_clock(date, minutes, if repeated { i64::max } else { i64::min })
}

/// The instants at which the local clock reads `wall`: none, one or two.
/// `Local.from_local_datetime` is not used because in chrono 0.4.45 its
/// `earliest` is the later instant of a repeated hour, and it calls the hour's
/// end repeated too. Going from an instant to the clock has no such cases.
fn instants_reading(wall: NaiveDateTime) -> [Option<i64>; 2] {
    let as_utc = wall.and_utc().timestamp();
    // The offsets in force a day either side cover both sides of a change.
    [-86_400, 86_400].map(|side| {
        let near = Local.timestamp_opt(as_utc + side, 0).single()?;
        let ts = as_utc - i64::from(near.offset().fix().local_minus_utc());
        let read = Local.timestamp_opt(ts, 0).single()?.naive_local();
        (read == wall).then_some(ts)
    })
}

fn parse_day(date: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()
}

pub fn day_start(date: &str) -> i64 {
    day_bounds(date).0
}

/// The first instant of the last `count` calendar dates, the one `now` falls on
/// being one of them.
fn start_of_last_dates(now: i64, count: i64) -> i64 {
    parse_day(&day_of(now)).map_or(now, |today| {
        day_start(&(today - TimeDelta::days(count - 1)).to_string())
    })
}

/// Those of `days` that fall on the last `count` calendar dates, `today` being
/// one of them. By date, because `days` stops where the log does.
pub fn last_dates<'a>(days: &'a [DayAgg], today: &str, count: u64) -> Vec<&'a DayAgg> {
    let Some(today) = parse_day(today) else {
        return Vec::new();
    };
    let before_first = today - Days::new(count);
    days.iter()
        .filter(|d| parse_day(&d.date).is_some_and(|date| date > before_first && date <= today))
        .collect()
}

/// The first instant of a local day and of the day after it.
pub fn day_bounds(date: &str) -> (i64, i64) {
    let at = |minutes| {
        parse_day(date)
            .and_then(|d| wall_clock(d, minutes, i64::min))
            .unwrap_or(0)
    };
    (at(0.0), at(MINUTES_PER_DAY))
}

/// Energy drawn from the pack between two samples, in Wh. Positive is drain.
///
/// `energy_now` is not a fixed ruler. The firmware re-estimates `energy_full`
/// as it learns the pack -- this one swings between 64.3 and 70.3 Wh, nearly
/// 9% -- and rebases `energy_now` along with it, so subtracting two raw
/// readings across a recalibration invents watt-hours that never flowed. When
/// the ruler moves, difference the state of charge instead and price it at the
/// newer capacity. Over one 16-hour suspend that is the difference between
/// "0.00 W" and the real 0.11 W.
fn drained_wh(prev: &Sample, cur: &Sample) -> Option<f64> {
    let (pe, ce) = (prev.energy_uwh?, cur.energy_uwh?);
    match (prev.full_uwh, cur.full_uwh) {
        (Some(pf), Some(cf)) if pf != cf && pf > 0 && cf > 0 => {
            let soc = pe as f64 / pf as f64 - ce as f64 / cf as f64;
            Some(soc * cf as f64 / 1e6)
        }
        _ => Some((pe - ce) as f64 / 1e6),
    }
}

/// The kernel reports hardware sleep modulo this many microseconds (71.6
/// minutes): intel_pmc_core casts it to u32 before handing it over
/// (`pm_report_hw_sleep_time((u32)...)` in drivers/platform/x86/intel/pmc/core.c,
/// v7.3), so `last_hw_sleep` and the `total_hw_sleep` built from it wrap (#13).
const HW_SLEEP_WRAP_US: i64 = 1 << 32;

/// `max_hw_sleep` as amd_pmc reports it (U64_MAX, saturated into the
/// column): a driver with no limit, which hands over all 64 bits.
const UNLIMITED_HW_SLEEP_US: i64 = i64::MAX;

/// What two clocks that time one suspend can differ by from rounding.
const CLOCK_SLACK_US: i64 = 2_000_000;

/// How far LPIT's count may stray from the kernel's. Both count the same
/// deep sleep, but each converts the platform's ticks to microseconds with
/// its own tick length: intel_pmc_core's is fixed in the driver, LPIT's
/// comes from the firmware's table.
const TICK_LENGTH_SLACK: f64 = 0.001;

/// Share of a suspend the platform spent in real hardware sleep, and whether
/// it is an estimate.
///
/// The kernel's per-suspend `last_hw_sleep`, or failing that the running
/// `total_hw_sleep`, gives the residency modulo [`HW_SLEEP_WRAP_US`]. ACPI
/// LPIT's counter is not cut to 32 bits of microseconds, so its delta says
/// how many wraps a long suspend lost; it can still roll over itself, and a
/// suspend across that has no delta. Without one, as many wraps go back as
/// fit in the suspend, which is right for a deep sleep (70 of the 71 long
/// suspends in #13 come out at 99% or more) and overstates a shallow one, so
/// that answer is marked estimated. Anything that lands outside 0..1 is not a
/// measurement, so it is dropped rather than clamped into looking plausible.
fn hw_residency(prev: &Sample, cur: &Sample, slept_s: i64) -> Option<(f64, bool)> {
    // Only intel_pmc_core and amd_pmc set the kernel's counters; with neither,
    // they read 0 whatever the sleep was, which is no measurement.
    if slept_s <= 0 || cur.max_hw_sleep_us == Some(0) {
        return None;
    }
    let window = slept_s * 1_000_000;
    let delta = |a: Option<i64>, b: Option<i64>| match (a, b) {
        (Some(a), Some(b)) if b >= a => Some(b - a),
        _ => None,
    };
    let from_total = delta(prev.hw_sleep_us, cur.hw_sleep_us);
    let per_suspend = cur
        .last_hw_sleep_us
        .filter(|&us| cur.kind == "resume" && us >= 0);
    // Until 2026-10-08 the two disagreed by a constant hour, and the
    // per-suspend count read 698 s for suspends of one to sixteen hours.
    if matches!((from_total, per_suspend), (Some(t), Some(p)) if t != p) {
        return None;
    }
    let reported = per_suspend.or(from_total)?;
    let lost_wraps = delta(prev.lpit_residency_us, cur.lpit_residency_us).and_then(|lpit| {
        let wraps = ((lpit - reported) as f64 / HW_SLEEP_WRAP_US as f64).round() as i64;
        let gap = (lpit - reported - wraps * HW_SLEEP_WRAP_US).abs() as f64;
        (wraps >= 0 && gap <= CLOCK_SLACK_US as f64 + lpit as f64 * TICK_LENGTH_SLACK)
            .then_some(wraps)
    });
    // 0 is the driver's own answer for a chip that never reached deep sleep,
    // and a value past one wrap did not come through the cast: amd_pmc
    // reports all 64 bits, which its unlimited `max_hw_sleep` says even for a
    // short count. A row from before the daemon read that limit is taken to
    // come from intel_pmc_core, the only other driver that reports.
    let may_have_wrapped = reported > 0
        && reported < HW_SLEEP_WRAP_US
        && cur.max_hw_sleep_us != Some(UNLIMITED_HW_SLEEP_US);
    let (wraps, estimated) = match lost_wraps {
        Some(wraps) => (wraps, false),
        None if may_have_wrapped => {
            let wraps = (window + CLOCK_SLACK_US - reported) / HW_SLEEP_WRAP_US;
            (wraps.max(0), wraps > 0)
        }
        None => (0, false),
    };
    let us = reported + wraps * HW_SLEEP_WRAP_US;
    // Hardware sleep is a subset of the suspend -- freeze and thaw are not in
    // it -- so it can never genuinely exceed `slept_s`.
    (us <= window + CLOCK_SLACK_US)
        .then(|| (round2((us as f64 / window as f64).min(1.0)), estimated))
}

/// Split an interval into the local days it spans, as (day, hours).
///
/// A suspend that starts on Sunday night and ends on Monday afternoon belongs
/// to both. Charging all sixteen hours to Sunday is how one day in the log
/// came to be thirty-two hours long.
fn per_day(t0: i64, t1: i64) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    let mut t = t0;
    while t < t1 && out.len() < 400 {
        // Midnight after `t`. Adding 86_400 would drift across a daylight-saving
        // change, so ask the calendar instead.
        let next = Local
            .timestamp_opt(t, 0)
            .single()
            .and_then(|d| wall_clock(d.date_naive(), MINUTES_PER_DAY, i64::min))
            .filter(|&n| n > t)
            .unwrap_or(t1);
        let end = t1.min(next);
        out.push((day_of(t), (end - t) as f64 / 3600.0));
        t = end;
    }
    out
}

#[derive(Default)]
struct Accum {
    wh: f64,
    hours: f64,
}

impl Accum {
    fn add(&mut self, wh: f64, hours: f64) {
        self.wh += wh;
        self.hours += hours;
    }
    fn bucket(&self, label: &str) -> Bucket {
        Bucket {
            label: label.to_string(),
            avg_w: average_w(self.wh, self.hours, 0.02),
            hours: round2(self.hours),
            wh: round2(self.wh),
        }
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Average draw over the time on battery, for a day, a band or a stretch.
/// `None` under `min_hours`, and where the gauge showed no drain in all that
/// time: a running machine draws something, so 0 W is not what it drew.
fn average_w(wh: f64, hours: f64, min_hours: f64) -> Option<f64> {
    (wh > 0.0 && hours > min_hours).then(|| round2(wh / hours))
}

fn buckets_by_hours(m: BTreeMap<String, Accum>) -> Vec<Bucket> {
    let mut v: Vec<Bucket> = m.iter().map(|(k, a)| a.bucket(k)).collect();
    v.sort_by(|a, b| {
        b.hours
            .partial_cmp(&a.hours)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    v
}

fn backlight_label(v: f64) -> &'static str {
    match v {
        v if v <= 25.0 => "0-25%",
        v if v <= 50.0 => "26-50%",
        v if v <= 75.0 => "51-75%",
        _ => "76-100%",
    }
}

fn cpu_label(v: f64) -> &'static str {
    match v {
        v if v < 5.0 => "idle (<5%)",
        v if v < 20.0 => "light (5-20%)",
        v if v < 50.0 => "busy (20-50%)",
        _ => "loaded (>50%)",
    }
}

fn display_label(on: i64, external: i64) -> String {
    if on == 0 {
        "screen off".to_string()
    } else if external == 0 {
        "laptop panel".to_string()
    } else if external == 1 {
        "+1 external".to_string()
    } else {
        format!("+{external} external")
    }
}

/// What [`analyse`] returns: the days, the sleeps, then the draw
/// bucketed by hour, power profile, display, backlight and CPU load.
pub type Analysis = (
    Vec<DayAgg>,
    Vec<Sleep>,
    Vec<Bucket>,
    Vec<Bucket>,
    Vec<Bucket>,
    Vec<Bucket>,
    Vec<Bucket>,
);

/// Walk the samples once and produce everything the dashboard needs.
pub fn analyse(rows: &[Sample]) -> Analysis {
    let mut days: BTreeMap<String, DayAgg> = BTreeMap::new();
    let mut sleeps: Vec<Sleep> = Vec::new();
    let mut by_hour: BTreeMap<u32, Accum> = BTreeMap::new();
    let mut by_profile: BTreeMap<String, Accum> = BTreeMap::new();
    let mut by_display: BTreeMap<String, Accum> = BTreeMap::new();
    let mut by_backlight: BTreeMap<String, Accum> = BTreeMap::new();
    let mut by_cpu: BTreeMap<String, Accum> = BTreeMap::new();
    // Weighted means for the per-day context columns.
    let mut day_ctx: BTreeMap<String, (f64, f64, f64, f64)> = BTreeMap::new();
    // Every full-charge reading of the day. The firmware re-estimates this
    // constantly, so the max is the top of the noise, not the capacity --
    // take the median.
    let mut day_full: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    // First and last sample in each day, so time we could not attribute is
    // visible rather than silently missing.
    let mut day_span: BTreeMap<String, (i64, i64)> = BTreeMap::new();

    for (i, cur) in rows.iter().enumerate() {
        let d = days.entry(day_of(cur.ts)).or_insert_with(|| DayAgg {
            date: day_of(cur.ts),
            ..Default::default()
        });
        if let Some(c) = cur.capacity {
            d.min_cap = Some(d.min_cap.map_or(c, |m: i64| m.min(c)));
            d.max_cap = Some(d.max_cap.map_or(c, |m: i64| m.max(c)));
        }
        // Health only from sysfs rows: seeded upower rows carry today's
        // energy_full stamped on every historical sample, which would draw a
        // flat -- and false -- degradation line.
        if cur.source == "sysfs" {
            if let Some(f) = cur.full_uwh {
                day_full
                    .entry(d.date.clone())
                    .or_default()
                    .push(f as f64 / 1e6);
            }
        } else {
            d.estimated = true;
        }
        let span = day_span.entry(d.date.clone()).or_insert((cur.ts, cur.ts));
        span.0 = span.0.min(cur.ts);
        span.1 = span.1.max(cur.ts);
        if let Some(c) = cur.cycles {
            d.cycles = Some(d.cycles.map_or(c, |m: i64| m.max(c)));
        }

        if i == 0 {
            continue;
        }
        let prev = &rows[i - 1];
        let dt = cur.ts - prev.ts;
        if dt <= 0 {
            continue;
        }
        let hours = dt as f64 / 3600.0;
        let drain = drained_wh(prev, cur);
        let drained = drain.unwrap_or(0.0);
        let date = day_of(prev.ts);
        let d = days.entry(date.clone()).or_insert_with(|| DayAgg {
            date: date.clone(),
            ..Default::default()
        });

        // How much of this interval was spent suspended. The daemon measures
        // it directly; older rows only have the hole to go on.
        let seeded = prev.source == "upower" || cur.source == "upower";
        // upower only wrote a row when the percentage changed, so a quiet
        // stretch on AC looks exactly like a suspend -- and, if the last
        // status was Discharging, like hours on battery. Neither is knowable,
        // so a wide gap between seeded rows is attributed to nothing at all.
        if seeded && dt > INFERRED_GAP_S {
            for (day, h) in per_day(prev.ts, cur.ts) {
                days.entry(day.clone())
                    .or_insert_with(|| DayAgg {
                        date: day,
                        ..Default::default()
                    })
                    .unaccounted_h += h;
            }
            continue;
        }
        let powered_off =
            !prev.boot_id.is_empty() && !cur.boot_id.is_empty() && prev.boot_id != cur.boot_id;

        // A `start` row means the sampler just came up. On the same boot that
        // is the sampler having been down -- an upgrade, a restart, a crash --
        // and the hole says nothing about what the machine was doing. Reading
        // it as a suspend is how a 16-minute rebuild became "27 W standby".
        if cur.kind == "start" && !powered_off {
            for (day, h) in per_day(prev.ts, cur.ts) {
                days.entry(day.clone())
                    .or_insert_with(|| DayAgg {
                        date: day,
                        ..Default::default()
                    })
                    .unaccounted_h += h;
            }
            continue;
        }
        let measured = cur.slept_s.is_some();
        let slept = match cur.slept_s {
            Some(s) => s,
            None if dt > INFERRED_GAP_S && !seeded => dt,
            _ => 0,
        };
        let is_sleep = if measured {
            slept > MEASURED_SLEEP_S
        } else {
            slept > 0
        };

        if is_sleep || powered_off {
            // A machine that was off has no `slept_s` to report -- the daemon
            // it would have come from was not running -- so the whole interval
            // is the outage.
            let sleep_h = if powered_off {
                dt as f64 / 3600.0
            } else {
                slept.max(0) as f64 / 3600.0
            };
            // The kernel's counters start again at boot.
            let residency = (!powered_off)
                .then(|| hw_residency(prev, cur, slept))
                .flatten();
            // Charge that arrived from the wall is not standby drain, and a
            // sleep that straddled a plug-in cannot be split. Say so.
            let on_ac = prev.ac != 0 || cur.ac != 0;
            // A pack that came out of the suspend *fuller* than it went in was
            // on a charger the endpoints did not admit to -- the old sampler
            // recorded "Discharging" straight through a 3-point gain. Reporting
            // that as 0.00 W standby is the flattering answer, not the true one.
            let gained = drain.is_some_and(|w| w < -0.05)
                || matches!((prev.capacity, cur.capacity), (Some(a), Some(b)) if b > a);
            let lost = match drain {
                Some(w) if !on_ac && !powered_off && !gained => Some(round2(w.max(0.0))),
                _ => None,
            };
            // The suspend ends at `cur`; place it there and work backwards, so
            // a sleep across midnight lands on both days in proportion.
            for (day, h) in per_day(cur.ts - (sleep_h * 3600.0) as i64, cur.ts) {
                let e = days.entry(day.clone()).or_insert_with(|| DayAgg {
                    date: day,
                    ..Default::default()
                });
                if powered_off {
                    e.off_h += h;
                } else {
                    e.asleep_h += h;
                    if let Some(w) = lost {
                        e.standby_wh += w * h / sleep_h.max(1e-9);
                        e.standby_h += h;
                    }
                }
            }
            sleeps.push(Sleep {
                start: prev.ts,
                end: cur.ts,
                hours: round2(sleep_h),
                drained_wh: lost,
                watts: match lost {
                    Some(w) if sleep_h > 0.0 => Some(round2(w / sleep_h)),
                    _ => None,
                },
                cap_from: prev.capacity,
                cap_to: cur.capacity,
                hw_residency: residency.map(|(share, _)| share),
                hw_residency_estimated: residency.is_some_and(|(_, estimated)| estimated),
                on_ac,
                powered_off,
                exact: prev.kind == "presleep" && cur.kind == "resume",
            });
            // An interval that was mostly sleep tells us nothing about awake
            // draw, so it is not counted as time on battery.
            continue;
        }

        d.awake_h += hours;
        if prev.status == "Discharging" {
            // The gauge can stand still or tick up from one sample to the next.
            // That is no drain, but the time counts, here and in every band, or
            // a gauge slower than the sampler would read as a high draw.
            let used = drained.max(0.0);
            d.battery_h += hours;
            d.drained_wh += used;
            let hour = Local
                .timestamp_opt(prev.ts, 0)
                .single()
                .map(|t| t.hour())
                .unwrap_or(0);
            by_hour.entry(hour).or_default().add(used, hours);
            if !prev.profile.is_empty() {
                by_profile
                    .entry(prev.profile.clone())
                    .or_default()
                    .add(used, hours);
            }
            if prev.elapsed_s.is_some() {
                // Context columns only exist on rows this daemon wrote.
                by_display
                    .entry(display_label(prev.displays_on, prev.external_displays))
                    .or_default()
                    .add(used, hours);
                if let Some(b) = prev.backlight {
                    by_backlight
                        .entry(backlight_label(b).to_string())
                        .or_default()
                        .add(used, hours);
                }
                if let Some(c) = cur.cpu_busy {
                    by_cpu
                        .entry(cpu_label(c).to_string())
                        .or_default()
                        .add(used, hours);
                }
            }
            let ctx = day_ctx.entry(date.clone()).or_insert((0.0, 0.0, 0.0, 0.0));
            if let Some(b) = prev.backlight {
                ctx.0 += b * hours;
                ctx.1 += hours;
            }
            if let Some(c) = cur.cpu_busy {
                ctx.2 += c * hours;
                ctx.3 += hours;
            }
        } else if (prev.status == "Charging" || prev.status == "Full") && drained < 0.0 {
            d.charged_wh += -drained;
        }
    }

    let mut out: Vec<DayAgg> = days.into_values().collect();
    for d in out.iter_mut() {
        d.avg_w = average_w(d.drained_wh, d.battery_h, 0.05);
        d.standby_w = if d.standby_h > 0.2 {
            Some(round2(d.standby_wh / d.standby_h))
        } else {
            None
        };
        if let Some(v) = day_full.get(&d.date) {
            let mut v = v.clone();
            v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            d.full_wh = Some(round2(v[v.len() / 2]));
        }
        if let Some((first, last)) = day_span.get(&d.date) {
            let observed = (last - first) as f64 / 3600.0;
            d.unaccounted_h = round2((observed - d.awake_h - d.asleep_h - d.off_h).max(0.0));
        }
        if let Some((bl, bh, cl, ch)) = day_ctx.get(&d.date) {
            if *bh > 0.0 {
                d.backlight = Some(round2(bl / bh));
            }
            if *ch > 0.0 {
                d.cpu_busy = Some(round2(cl / ch));
            }
        }
        d.awake_h = round2(d.awake_h);
        d.battery_h = round2(d.battery_h);
        d.asleep_h = round2(d.asleep_h);
        d.off_h = round2(d.off_h);
        d.drained_wh = round2(d.drained_wh);
        d.charged_wh = round2(d.charged_wh);
        d.standby_wh = round2(d.standby_wh);
        d.standby_h = round2(d.standby_h);
    }

    let hour_buckets = (0..24)
        .map(|h| {
            by_hour
                .get(&h)
                .map(|a| a.bucket(&format!("{h:02}")))
                .unwrap_or(Bucket {
                    label: format!("{h:02}"),
                    avg_w: None,
                    hours: 0.0,
                    wh: 0.0,
                })
        })
        .collect();

    (
        out,
        sleeps,
        hour_buckets,
        buckets_by_hours(by_profile),
        buckets_by_hours(by_display),
        buckets_by_hours(by_backlight),
        buckets_by_hours(by_cpu),
    )
}

/// Per-day series for the intra-day charts, bucketed so the page stays small.
pub fn curves(rows: &[Sample], bucket_s: i64) -> BTreeMap<String, Curve> {
    // One bucket: last capacity, discharge watts, CPU busy, state code.
    type Slot = (Option<i64>, Vec<f64>, Vec<f64>, u8);
    let mut per_day: BTreeMap<String, BTreeMap<i64, Slot>> = BTreeMap::new();
    for r in rows {
        let slot = (minutes_of(r.ts) * 60.0) as i64 / bucket_s;
        let day = per_day.entry(day_of(r.ts)).or_default();
        let e = day.entry(slot).or_insert((None, Vec::new(), Vec::new(), 0));
        if r.capacity.is_some() {
            e.0 = r.capacity;
        }
        match r.status.as_str() {
            "Discharging" => {
                e.3 = 1;
                if let Some(p) = r.power_uw {
                    if p > 0 {
                        e.1.push(p as f64 / 1e6);
                    }
                }
            }
            "Charging" => e.3 = 2,
            "Full" | "Not charging" => e.3 = 3,
            _ => {}
        }
        if let Some(c) = r.cpu_busy {
            e.2.push(c);
        }
    }

    let mean = |v: &Vec<f64>| -> Option<f64> {
        if v.is_empty() {
            None
        } else {
            Some(round2(v.iter().sum::<f64>() / v.len() as f64))
        }
    };
    per_day
        .into_iter()
        .map(|(day, slots)| {
            let mut c = Curve::default();
            for (slot, (cap, w, cpu, state)) in slots {
                c.t.push(round2(slot as f64 * bucket_s as f64 / 60.0));
                c.cap.push(cap);
                c.w.push(mean(&w));
                c.cpu.push(mean(&cpu));
                c.state.push(state);
            }
            (day, c)
        })
        .collect()
}

/// A power profile that was active somewhere in a stretch, and for how long.
#[derive(Debug, Clone, Serialize)]
pub struct StretchProfile {
    pub label: String,
    pub hours: f64,
}

/// What explains one brushed stretch of the draw chart: the draw itself, the
/// context it happened under, and the processes that burned CPU in it.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Stretch {
    pub start: i64,
    pub end: i64,
    pub battery_h: f64,
    pub drained_wh: f64,
    pub avg_w: Option<f64>,
    pub ac_h: f64,
    pub asleep_h: f64,
    pub off_h: f64,
    pub unaccounted_h: f64,
    /// Mean backlight across the awake part of the stretch, 0-100. Unlike the
    /// per-day column this is not restricted to time on battery: the question
    /// a brush answers is what the window looked like, not what it cost.
    pub backlight: Option<f64>,
    /// Mean CPU busy across the awake part of the stretch.
    pub cpu_busy: Option<f64>,
    pub profiles: Vec<StretchProfile>,
    pub top_procs: Vec<ProcDelta>,
}

/// The walk `analyse` does, clipped to one stretch of one day. The rules have
/// to match its exactly, or a stretch will contradict the day it sits in: a
/// seeded gap is attributed to nothing, a measured suspend is standby and not
/// draw, and every number is an attribute of the interval between two samples.
/// An interval straddling an edge contributes its overlap, with its energy
/// spread across the interval proportionally -- the same assumption the chart
/// makes when it draws a straight line between two points.
pub fn stretch_from_rows(rows: &[Sample], start: i64, end: i64) -> Stretch {
    let mut s = Stretch {
        start,
        end,
        ..Default::default()
    };
    let mut by_profile: BTreeMap<String, f64> = BTreeMap::new();
    let (mut bl_w, mut bl_h) = (0.0, 0.0);
    let (mut cpu_w, mut cpu_h) = (0.0, 0.0);

    for i in 1..rows.len() {
        let (prev, cur) = (&rows[i - 1], &rows[i]);
        let dt = cur.ts - prev.ts;
        if dt <= 0 {
            continue;
        }
        let (lo, hi) = (prev.ts.max(start), cur.ts.min(end));
        if hi <= lo {
            continue;
        }
        let overlap_h = (hi - lo) as f64 / 3600.0;
        let share = overlap_h / (dt as f64 / 3600.0);

        // Everything below mirrors `analyse` branch for branch.
        let seeded = prev.source == "upower" || cur.source == "upower";
        if seeded && dt > INFERRED_GAP_S {
            s.unaccounted_h += overlap_h;
            continue;
        }
        let powered_off =
            !prev.boot_id.is_empty() && !cur.boot_id.is_empty() && prev.boot_id != cur.boot_id;
        if cur.kind == "start" && !powered_off {
            s.unaccounted_h += overlap_h;
            continue;
        }
        let measured = cur.slept_s.is_some();
        let slept = match cur.slept_s {
            Some(v) => v,
            None if dt > INFERRED_GAP_S && !seeded => dt,
            _ => 0,
        };
        let is_sleep = if measured {
            slept > MEASURED_SLEEP_S
        } else {
            slept > 0
        };
        if is_sleep || powered_off {
            // The suspend ends at `cur`; it occupies the `slept` seconds before
            // that, wherever they fall -- the same placement `analyse` uses, so
            // a sleep across the edge of the brush is split, not swallowed.
            let sleep_h = if powered_off {
                dt as f64 / 3600.0
            } else {
                slept.max(0) as f64 / 3600.0
            };
            let (lo, hi) = (
                (cur.ts - (sleep_h * 3600.0) as i64).max(start),
                cur.ts.min(end),
            );
            if hi > lo {
                let h = (hi - lo) as f64 / 3600.0;
                if powered_off {
                    s.off_h += h;
                } else {
                    s.asleep_h += h;
                }
            }
            continue;
        }

        if prev.status == "Discharging" {
            s.battery_h += overlap_h;
            if let Some(w) = drained_wh(prev, cur) {
                if w > 0.0 {
                    s.drained_wh += w * share;
                }
            }
        } else {
            s.ac_h += overlap_h;
        }
        if let Some(b) = prev.backlight {
            bl_w += b * overlap_h;
            bl_h += overlap_h;
        }
        if let Some(c) = cur.cpu_busy {
            cpu_w += c * overlap_h;
            cpu_h += overlap_h;
        }
        if !prev.profile.is_empty() {
            *by_profile.entry(prev.profile.clone()).or_default() += overlap_h;
        }
    }

    s.avg_w = average_w(s.drained_wh, s.battery_h, 0.02);
    if bl_h > 0.0 {
        s.backlight = Some(round2(bl_w / bl_h));
    }
    if cpu_h > 0.0 {
        s.cpu_busy = Some(round2(cpu_w / cpu_h));
    }
    let mut profiles: Vec<StretchProfile> = by_profile
        .into_iter()
        .map(|(label, hours)| StretchProfile {
            label,
            hours: round2(hours),
        })
        .collect();
    profiles.sort_by(|a, b| {
        b.hours
            .partial_cmp(&a.hours)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    s.profiles = profiles;
    s.battery_h = round2(s.battery_h);
    s.drained_wh = round2(s.drained_wh);
    s.ac_h = round2(s.ac_h);
    s.asleep_h = round2(s.asleep_h);
    s.off_h = round2(s.off_h);
    s.unaccounted_h = round2(s.unaccounted_h);
    s
}

/// Everything the stretch card shows, for one brushed window of one day.
pub fn window_summary(
    store: &Store,
    date: &str,
    from_min: f64,
    to_min: f64,
) -> rusqlite::Result<Stretch> {
    let (a, b) = (from_min.min(to_min), from_min.max(to_min));
    // The minutes are the chart's, read off the wall clock by `curves`, and
    // the chart draws both passes of a repeated hour in the same place.
    let day = parse_day(date);
    let start = day.and_then(|d| wall_clock(d, a, i64::min)).unwrap_or(0);
    let end = day.and_then(|d| brush_end(d, b)).unwrap_or(0);
    let mut rows = store.rows(start, end)?;
    // A stretch can easily contain no rows at all -- an hour inside a suspend,
    // say -- so bracket it with the nearest rows on both sides. The pairs those
    // form are the intervals that enter and leave the window; without them the
    // brush would read as nothing rather than as the suspend it sits in.
    if let Some(before) = store.row_before(start)? {
        rows.insert(0, before);
    }
    if let Some(after) = store.row_after(end)? {
        rows.push(after);
    }
    let mut st = stretch_from_rows(&rows, start, end);
    st.top_procs = store.top_procs_on_battery(start, end, 8)?;
    Ok(st)
}

/// Everything the window shows, in one call, over the last `days` calendar
/// dates, today being one of them. The curves cover the last `curve_days` of
/// those.
pub fn dashboard(store: &Store, days: i64, curve_days: i64) -> rusqlite::Result<Dashboard> {
    dashboard_at(store, crate::sysfs::now_unix(), days, curve_days)
}

/// [`dashboard`] as it reads at `now`.
pub fn dashboard_at(
    store: &Store,
    now: i64,
    days: i64,
    curve_days: i64,
) -> rusqlite::Result<Dashboard> {
    let since = start_of_last_dates(now, days);
    // A clock that ran ahead leaves rows in the future. They are not the
    // present, and would hide that nothing has been written since.
    let until = now + 1;
    let mut rows = store.rows(since, until)?;
    let last = store.row_before(until)?;
    // The first date usually starts inside a suspend, and the row before it is
    // where that suspend began.
    if let Some(before) = store.row_before(since)? {
        rows.insert(0, before);
    }
    let (mut aggs, sleeps, by_hour, by_profile, by_display, by_backlight, by_cpu) = analyse(&rows);
    let first_date = day_of(since);
    aggs.retain(|d| d.date >= first_date);

    let curve_since = start_of_last_dates(now, curve_days.min(days));
    let recent: Vec<Sample> = rows
        .iter()
        .filter(|r| r.ts >= curve_since)
        .cloned()
        .collect();
    let curve = curves(&recent, 120);

    let (samples, first, bytes) = store.stats()?;
    let seeded: i64 = store.conn.query_row(
        "SELECT COUNT(*) FROM samples WHERE source = 'upower' AND ts >= ?1",
        [since],
        |r| r.get(0),
    )?;

    Ok(Dashboard {
        generated: now,
        range_days: days,
        battery: last.as_ref().map(battery_from),
        last_sample: last.as_ref().map(|row| LastSample::at(row, now)),
        days: aggs,
        curve,
        hw_sleep: hw_sleep(&sleeps),
        sleeps,
        by_hour,
        by_profile,
        by_display,
        by_backlight,
        by_cpu,
        top_procs: store.top_procs_on_battery(since, until, 12)?,
        log: LogInfo {
            samples,
            since: first.map(day_of),
            bytes,
            seeded,
        },
    })
}

pub fn battery_from(s: &Sample) -> BatteryNow {
    let full_wh = s.full_uwh.map(|v| round2(v as f64 / 1e6));
    let design_wh = s.design_uwh.map(|v| round2(v as f64 / 1e6));
    BatteryNow {
        model: s.model.clone(),
        capacity: s.capacity,
        status: s.status.clone(),
        power_w: s.power_uw.map(|v| round2(v as f64 / 1e6)),
        profile: s.profile.clone(),
        full_wh,
        design_wh,
        health: match (full_wh, design_wh) {
            (Some(f), Some(d)) if d > 0.0 => Some(round2(100.0 * f / d)),
            _ => None,
        },
        cycles: s.cycles,
        runtime_h: match (s.status.as_str(), s.energy_uwh, s.power_uw) {
            ("Discharging", Some(e), Some(p)) if p > 0 => Some(round2(e as f64 / p as f64)),
            _ => None,
        },
        backlight: s.backlight,
        displays_on: s.displays_on,
        external_displays: s.external_displays,
        cpu_busy: s.cpu_busy,
        temp_c: s.temp_c,
    }
}
