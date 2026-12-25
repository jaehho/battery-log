# battery-log

What the battery did, and why.

A sampler daemon writes one row a minute — faster while on battery, and once on
each side of every suspend — into a SQLite file. A desktop window reads it back
as charts: the day's charge and draw, the drain of every sleep, and what was on
screen and burning CPU while the energy went.

Nothing else on the desktop keeps this. UPower's own history is root-owned,
capped at a few days, records percent rather than energy, and has no query
surface; a battery applet shows the instant. This answers "what drained it
yesterday", "is the pack degrading", and "did that suspend actually suspend".

## Install

Arch, from the AUR:

```
paru -S battery-log-git
systemctl --user enable --now battery-logd
```

Or from a checkout, into `~/.local`, with no root and no AUR:

```
make install
systemctl --user enable --now battery-logd
```

That install is live: launches run the checkout's last build and rebuild the tree in the background for the next one, so edits land on the next launch or daemon restart without a package cycle; `BATTERY_LOG_NO_REBUILD=1` skips that rebuild for a script that calls `battery-log` often. A failed build never replaces a running binary — it lands in `~/.local/state/battery-log-live.log` instead. The two installs can coexist; the wrapper shadows the package in `PATH`, and either `make uninstall` or removing the package leaves the other working.

The first run adopts an existing `~/.local/state/battery.db` (the shell/Python
sampler this replaces) and, failing that, seeds itself from UPower's history so
the window has something to show on day one.

## Use

```
battery-log            the window
battery-log status     the same numbers as text
battery-log dump       the same numbers as JSON
battery-logd           the sampler and battery warnings (what the user service runs)
```

In the window: `1`–`4` switch tabs, `r` reloads, the range selector at the top right sets how far back the aggregates go, in calendar dates with today as the last. Dragging across the draw chart explains that stretch — its cost, brightness, profile, and the processes that burned CPU inside exactly those minutes.

## What it records

Per sample, in `~/.local/state/battery-log/history.db`:

- **the pack** — status, percent, energy, full-charge and design capacity,
  power, voltage, cycle count, whether mains is attached, the power profile.
- **the context** — backlight, how many displays are lit and how many are
  external, CPU busy and deep-idle residency, load, package temperature, wifi
  and bluetooth state.
- **the time** — wall seconds since the last sample, how many of them the
  machine was *suspended* (the gap between `CLOCK_BOOTTIME` and
  `CLOCK_MONOTONIC`, so it is exact even with nothing watching), the kernel's
  hardware-sleep counter, and the boot id.
- **the cost** — once a minute on battery, the five processes that used the
  most CPU since the last snapshot.

## Battery warnings

The daemon also shows UPower's `WarningLevel` as one notification: *low*,
then *critical* in the same slot, then the critical action UPower reports
through `GetCriticalAction` (*suspending*, *hibernating*, *shutting down*),
closed when the charger goes in. It has no thresholds of its own. They come
from `UPower.conf` (`PercentageLow`, `PercentageCritical`, `PercentageAction`),
the same numbers that drive UPower's critical action, so the warning and the
action cannot disagree. It follows `PropertiesChanged` instead of polling, speaks only when
the level changes, and never suspends anything itself. `--no-notify` turns it
off.

## Why a daemon and not a timer

A `systemd` timer cannot do the two things that make the numbers trustworthy:

- **Suspend boundaries.** The daemon holds a logind delay inhibitor and samples
  on `PrepareForSleep`, so a sleep is one clean interval with a reading at each
  end. Inferring sleeps from holes in a timer's output turns a missed tick into
  a 20 W "standby drain".
- **An interval that follows the machine.** 20 seconds on battery, where the
  detail matters; 60 on wall power, where nothing moves.

Everything it reads is unprivileged: `/sys/class/power_supply`, `/sys/class/drm`,
`/sys/class/backlight`, `/sys/devices/system/cpu/cpuidle`, `/sys/power`, and
`/proc`. No root, no RAPL, no `powertop`.

## What the numbers refuse to say

Most of `analysis.rs` is about not answering. The failure mode of a battery
chart is a plausible wrong number, so an interval that cannot be read is
attributed to nothing and shows as *unaccounted*, and a value that cannot be
measured prints as a dash rather than a zero. The rules that cost the most to
learn, each pinned by a test in `crates/battery-log-core/tests/analysis.rs`:

- **`energy_now` is not a fixed ruler.** The firmware re-estimates
  `energy_full` as it learns the pack — this one moves about 6 Wh, nearly 9% —
  and rebases `energy_now` with it. Subtracting two raw readings across a
  recalibration invents watt-hours. Where the ruler moves, the state of charge
  is differenced instead. Over one 16-hour suspend that is the difference
  between "0.00 W" and the real 0.11 W.
- **A gauge that stands still is not time off battery.** The sampler can be faster than `energy_now` moves. An interval with no drain in it still counts as time on battery, for the day, the brushed stretch and every band alike; leaving it out would read a gauge with one step a minute as three times the draw. Where no drain shows at all, the average is a dash, not 0 W.
- **A sleep on the charger has no standby number.** Neither does one the pack
  came out of fuller than it went in. Both used to report 0.00 W, which is the
  most flattering possible lie.
- **The kernel's hardware-sleep count wraps every 71.6 minutes.** `intel_pmc_core` truncates it to 32 bits of microseconds, so an 11-hour suspend at 99.9% read as 5% (#13). The daemon also records ACPI LPIT's counter of the same sleep, which is not cut that way, and its delta says how many wraps a suspend lost. Suspends without that counter get back as many wraps as fit in them, which is right for a deep sleep and overstates a shallow one, so the window hatches those as estimates. A reading of 0 (no deep sleep at all) gets none, and neither does a reading from a driver that does not truncate, such as `amd_pmc`: the daemon records the kernel's `max_hw_sleep` with each sample, which is unlimited there, and in older rows a reading past 2^32 µs gives such a driver away. A `max_hw_sleep` of 0 means no driver reports at all, and such suspends show no residency rather than 0%. Since an estimate cannot come out low, the window's Hardware sleep figure and `battery-log status` average measured suspends only, weighted by hours, and say how many estimated hours they leave out. Until 2026-10-08 the running `total_hw_sleep` and the per-suspend `last_hw_sleep` disagreed, the latter reading 698 s for suspends of one to sixteen hours; where they disagree, or a reading claims more hardware sleep than there was sleep, no residency is shown.
- **An old last sample is not the present.** Past five minutes without a row, the window's footer and `battery-log status` say for how long nothing was recorded, and whether the last sample was taken as the machine went to sleep. That is no excuse for the silence: the next one is due the moment it wakes.
- **A suspend across midnight belongs to both days.** Charging all of it to the
  first is how one day in the log came back thirty-two hours long.
- **A hole is not a suspend.** A measured one has to exceed a minute; an
  inferred one has to exceed ten. A `start` row means the sampler was down, a
  changed `boot_id` means the machine was off, and a gap between UPower's
  seeded rows means nothing at all.

The window carries the same distinction: solid marks are measured, hatched ones are estimated, from the seeded rows UPower left behind, from a suspend the sampler did not see both ends of, or from a hardware-sleep count with wraps put back.

## Layout

```
crates/battery-log-core/   sampling, storage, and the analysis
  src/sysfs.rs             reading the machine
  src/procs.rs             per-process CPU deltas
  src/store.rs             the SQLite log, and adopting the old one
  src/analysis.rs          rows -> the numbers the window draws
  src/daemon.rs            the loop, the sleep signals, the inhibitor
  src/notify.rs            UPower warning level -> one notification
  src/bin/battery-logd.rs  the sampler binary (no GUI linked)
src-tauri/                 the window: IPC commands and the text/JSON CLI
ui/                        the dashboard — static HTML, CSS and one JS file
scripts/                   the live wrapper `make install` lays down, and the checks `make test` runs
packaging/                 AUR recipe, user service, launcher entry
```

`make test` covers the interval walk, which is where every number comes from and whose failure mode is a plausible-looking wrong chart, under every time zone in `zone1970.tab` (`scripts/test-zones`), since a fixture can pass in one zone and fail where it sits near midnight — plus the install wrapper, whose failure mode is silently running nothing, and the window's calls, whose failure mode is a key Tauri never reads (`scripts/test-invoke-keys`), and what the window shows for given numbers (`scripts/test-window`, which needs `node`).

`make lint` runs clippy with warnings as errors, then `cargo fmt --check`. `make help` lists every target.
