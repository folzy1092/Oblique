# Performance evidence

The evaluation host is a Linux x86_64 Debian 13 cloud guest with four CPU
cores of cgroup quota, 16 GiB cgroup memory, no physical monitor and no
dedicated GPU evidence. A cloud frame submission cannot prove 180 Hz.
The old memory report is historical, with a different build and workload.

Run both builds on the same device, OS, driver, power profile, display, DPI,
effects, renderer quality, engine state, accounts and fixture. Record both SHAs,
the lockfile, package sizes and process tree. Use 20 cold and 20 warm launches
and at least five 60-second ABBA traces per scenario. Keep failed trials.
Report p50/p95/p99, variance, missed frames, input-to-display, CPU in single-core
units, PSS/private bytes/physical footprint, GPU and child process memory.
Record 60/120/180 Hz and IME separately. Repeat idle, tray, 30-minute and 8-hour
soaks. A missing workload, unmatched data, absent hardware or missing baseline
always leaves the comparison inconclusive. Do not reduce quality for a score.

|Scenario|Original|Oblique|Verdict|
|---|---|---|---|
|Paired launch, interaction, frames, idle, media, soak|Pending|Pending|No paired acceptance data|

## Linux driver check, 2026-12-29 22:14 UTC

[Harness](docs/PERF_HARNESS.md) at 53323c5 passed 10 local tests. The
unoptimized lab executable changed during integration. The sampled file had
SHA-256 `41f4fcc322cf2d1e5e25403ce014dfd8e764643b9daea48515a6647fb3eff01d`.
The host was also compiling and running screen captures on another display.

|Isolated Xvfb, software GL|Observed|Tree RSS / PSS (KiB)|
|---|---|---|
|Fresh XDG cache, one start|Content 6,774 ms, first observable response 7,486 ms|137,048 / 93,774|
|Reused XDG cache, one start|Content 4,194 ms, first observable response 5,106 ms|127,556 / 87,324|
|3 s static|No change in CPU ticks at 100 Hz|127,044 / 87,195|
|3 s scroll, invalid|Generator sent 27/30 inputs, visible updates in 3/3 probes|127,368 / 87,858|

Both earlier preflights and the failed scroll trial were retained locally.
These values include the driver. No performance gain can be inferred.

## On-demand UI timing

In Settings, open About and expand «Диагностика интерфейса». Start measurement,
exercise the client, return to the panel, and stop it to preview the report.
The session is off by default and discarded on lock or account activation.
Only the 1,024 most recent CPU-side UI preparation intervals are kept.
The measured interval starts before polling the model and ends in the
eframe output hook. The nearest-rank quantiles in microseconds exclude
GPU submission, presentation, vsync and input-to-display latency.
Timing uses a monotonic clock. Counts of received events, 64-event batches
and peak commands per frame cover the entire selected interval. Reaching
the batch limit does not prove there was a backlog.

The local report schema contains one lab flag and ten integer counters.
The displayed JSON is the entire payload. Saving a new `.obliquediag` file
requires a separate file choice and is disabled in the synthetic UI. No
message text, chat names, usernames, process IDs, account identifiers,
paths, API data or event bodies are collected. Nothing is sent externally.
Use the external paired measurement method above for device comparisons.

## Repeated dialog switches and search

Use a new private output directory for each test. On the disposable test
host, follow [the Xvfb setup](docs/PERF_HARNESS.md) with the isolated Rust
lab executable. The first command exercises 20 switches and 2 search cycles.
The second runs for at least 30 minutes with 1,000 alternating selections,
100 search open and dismiss cycles and process tree samples every 10 switches.

```sh
python3 -B qa/perf/soak.py target/debug/oblique private/short --preflight
python3 -B qa/perf/soak.py target/debug/oblique private/soak
```

The driver compares the two rendered heading regions and checks the state of
the search button on a private virtual display. It saves numerical results
only. Observed click times include the driver and screen readback. The
startup sequence includes an extra settle interval. Exclude it from launch
comparisons. This is a diagnostic of a single synthetic client with forced
test teardown. It does not cover the full PERF-07 scenarios or prove a
performance gain on Windows or Apple Silicon.
