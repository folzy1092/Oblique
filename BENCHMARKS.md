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
