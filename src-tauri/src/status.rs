//! The text summary. Same analysis as the window, no GUI.

use std::io::Write;

use battery_log_core::analysis::{self, DayAgg};
use battery_log_core::store::Store;
use battery_log_core::sysfs::now_unix;

const WEEK_DAYS: i64 = 7;

fn hm(hours: f64) -> String {
    let total = (hours * 60.0).round() as i64;
    format!("{}h{:02}m", total / 60, total % 60)
}

pub fn print() -> Result<(), Box<dyn std::error::Error>> {
    write_summary(&mut std::io::stdout().lock(), &Store::open()?, now_unix())
}

fn write_summary(
    out: &mut impl Write,
    store: &Store,
    now: i64,
) -> Result<(), Box<dyn std::error::Error>> {
    let d = analysis::dashboard_at(store, now, WEEK_DAYS, 1)?;
    if let Some(b) = &d.battery {
        let mut line = format!(
            "{}  {}%, {}",
            b.model,
            b.capacity.unwrap_or(0),
            b.status.to_lowercase()
        );
        if let Some(w) = b.power_w {
            line.push_str(&format!(", {w:.1} W"));
        }
        if let Some(h) = b.runtime_h {
            line.push_str(&format!(", {} left", hm(h)));
        }
        writeln!(out, "{line}")?;
        // Health reads the most recent day's *median* full-charge capacity, not
        // whatever the firmware is showing this second -- it re-estimates all
        // day, and this pack swings about 6 Wh doing it.
        let full = d.days.iter().rev().find_map(|x| x.full_wh).or(b.full_wh);
        if let (Some(f), Some(des)) = (full, b.design_wh) {
            writeln!(
                out,
                "health   {:.1}%  ({f:.1} / {des:.1} Wh)   {} cycles",
                100.0 * f / des,
                b.cycles.unwrap_or(0)
            )?;
        }
    }
    if let Some(last) = d.last_sample.filter(|s| s.stale) {
        let taken = if last.presleep {
            " (the last sample was taken as the machine went to sleep)"
        } else {
            ""
        };
        writeln!(
            out,
            "sampler  nothing recorded for {}; everything here is from before that{taken}",
            hm(last.age_s as f64 / 3600.0)
        )?;
    }

    let today = analysis::local_day(now);
    if let Some(t) = d.days.iter().find(|x| x.date == today) {
        let avg = t
            .avg_w
            .map(|w| format!(", avg {w:.1} W"))
            .unwrap_or_default();
        writeln!(
            out,
            "today    {} on battery, {:.1} Wh used{avg}",
            hm(t.battery_h),
            t.drained_wh
        )?;
        if let Some(sw) = t.standby_w {
            writeln!(
                out,
                "         {} asleep, {:.2} Wh standby ({sw:.2} W)",
                hm(t.asleep_h),
                t.standby_wh
            )?;
        }
    }

    let week: Vec<&DayAgg> = d.days.iter().filter(|x| x.battery_h > 0.05).collect();
    let wh: f64 = week.iter().map(|x| x.drained_wh).sum();
    let hours: f64 = week.iter().map(|x| x.battery_h).sum();
    if hours > 0.0 {
        writeln!(
            out,
            "{WEEK_DAYS} days   avg {:.1} W over {} on battery ({}/day), {wh:.0} Wh total",
            wh / hours,
            hm(hours),
            hm(hours / week.len().max(1) as f64)
        )?;
    }

    // Suspends are the reason the daemon exists; say how they went. Only the
    // sleeps with a readable drain go into the average -- one spent on AC
    // would otherwise pull it toward a flattering zero.
    let sleeps: Vec<_> = d
        .sleeps
        .iter()
        .filter(|s| !s.powered_off && s.hours > 0.1)
        .collect();
    let measured: Vec<_> = sleeps.iter().filter(|s| s.drained_wh.is_some()).collect();
    if !measured.is_empty() {
        let slept: f64 = measured.iter().map(|s| s.hours).sum();
        let lost: f64 = measured.iter().flat_map(|s| s.drained_wh).sum();
        writeln!(
            out,
            "standby  {:.2} W asleep ({} over {} of {} sleeps)",
            lost / slept.max(0.001),
            hm(slept),
            measured.len(),
            sleeps.len()
        )?;
    }
    if let Some(hw) = &d.hw_sleep {
        let note = if hw.estimated {
            ", estimated with lost wraps put back".to_string()
        } else if hw.estimated_hours_left_out > 0.0 {
            format!(
                ", leaving out {} estimated",
                hm(hw.estimated_hours_left_out)
            )
        } else {
            String::new()
        };
        writeln!(
            out,
            "hw sleep {:.0}% of {} asleep{note}",
            100.0 * hw.share,
            hm(hw.hours)
        )?;
    }

    writeln!(
        out,
        "log      {} samples since {}, {:.1} MB",
        d.log.samples,
        d.log.since.unwrap_or_else(|| "?".into()),
        d.log.bytes as f64 / 1e6
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use battery_log_core::model::Sample;
    use std::path::Path;

    const NOW: i64 = 1_773_230_400;

    fn reading(ts: i64, kind: &str) -> Sample {
        Sample {
            ts,
            kind: kind.into(),
            status: "Discharging".into(),
            capacity: Some(60),
            source: "sysfs".into(),
            ..Default::default()
        }
    }

    fn summary(rows: &[Sample], now: i64) -> String {
        let store = Store::open_at(Path::new(":memory:")).unwrap();
        for row in rows {
            store.insert(row, &[]).unwrap();
        }
        let mut out = Vec::new();
        write_summary(&mut out, &store, now).unwrap();
        String::from_utf8(out).unwrap()
    }

    /// Asleep from 23:00, awake at 09:00, read at 17:00: the resume row never
    /// came, so the eight waking hours are missing too, and the suspend does
    /// not account for the silence (#18).
    #[test]
    fn an_old_last_sample_is_never_put_down_to_sleep() {
        let after = |kind| summary(&[reading(NOW - 18 * 3600, kind)], NOW);
        for text in [after("presleep"), after("tick")] {
            assert!(
                text.contains("nothing recorded for 18h00m; everything here is from before that"),
                "{text}"
            );
            assert!(!text.contains("since the machine"), "{text}");
        }
        assert!(after("presleep").contains("(the last sample was taken as"));
        assert!(!after("tick").contains("went to sleep"));
        assert!(!summary(&[reading(NOW - 60, "tick")], NOW).contains("nothing recorded"));
    }

    /// Every line below "7 days" is about the same seven dates: the shallow,
    /// costly suspend on the eighth date back is in none of them (#19).
    #[test]
    fn the_suspend_lines_cover_the_seven_days() {
        let mut rows = Vec::new();
        for (date, lost_uwh, hw_sleep_us) in [
            ("2026-03-04", 2_000_000, 0),
            ("2026-03-08", 200_000, 7_200_000_000),
        ] {
            let start = analysis::day_start(date) + 12 * 3600;
            let mut before = reading(start, "presleep");
            before.energy_uwh = Some(40_000_000);
            let mut after = reading(start + 2 * 3600, "resume");
            after.energy_uwh = Some(40_000_000 - lost_uwh);
            after.slept_s = Some(2 * 3600);
            after.last_hw_sleep_us = Some(hw_sleep_us);
            rows.extend([before, after]);
        }
        // The sampler was down between the two.
        rows[2].kind = "start".into();

        let text = summary(&rows, analysis::day_start("2026-03-11") + 15 * 3600);
        assert!(
            text.contains("standby  0.10 W asleep (2h00m over 1 of 1 sleeps)"),
            "{text}"
        );
        assert!(text.contains("hw sleep 100% of 2h00m asleep"), "{text}");
    }
}
