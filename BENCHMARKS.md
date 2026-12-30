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

## History buffer check

The [offline test](crates/desktop/src/model/scaling.rs) keeps seven independent
models alive, each with 10,000 dialogs. The desktop normally holds one active
model. This stress test uses no live accounts or network. Each model receives
100,000 messages in 50-row pages from newest to oldest, then one live message.
The deterministic text includes Cyrillic, Arabic, emoji and a long message
every 257 rows. The test compares every field against the earlier Rust
`Vec::append` path from `d5469a8`, then deletes 10,000 IDs per model and
checks the complete surviving order. Run it separately from timing trials.

The native development workflow runs this otherwise ignored test on each
selected target before packaging. It checks for a complete synthetic run
and records the row buffer sizes. These are allocation capacities for the
two Rust implementations. Neither process memory nor a comparison against
MawGram can be inferred from these numbers.

```sh
cargo test --locked --release -p oblique --features lab model::scaling -- --include-ignored --nocapture --test-threads=1
```

One local structural check on Linux x86_64 used rustc 1.101.0 and debug lab
dependencies. Each `Message` occupied 56 bytes in the row buffer. The values
below are summed `capacity() × size_of::<Message>()` across seven models.

|Checkpoint|Previous vector, bytes|Double-ended queue, bytes|
|---|---:|---:|
|After all history pages|39,200,000|41,431,656|
|After the next live message in each chat|78,400,000|41,431,656|

When full, a large queue requests an extra eighth of its row count. This
uses additional space before the first live message in this test. The vector
copied 699,650,000 existing rows across 13,993 prepends. The queue grew on
406 of those prepends. The sum of row counts at growth was 5,965,050.
Actual bytes moved depend on the allocator and queue layout. These figures
exclude the text allocations, dialogs, renderer and other process memory.
Timing and parity with MawGram still require paired release trials on
Apple Silicon and Windows x64.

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

## Completed 30-minute synthetic run

29 December 2026 23:04–23:34 UTC, isolated copy from `69e91c8` with SHA-256
`4859175a369428fc41990a774bba4a47e8bad101db986ac7ed98050019bf52df`.
This was a development build on the virtual display with concurrent builds
and software GL. The collector could not attest the build profile. Two
short setup attempts failed on window sizing and search activation before
successful preflight. The full run completed all 1,000 alternating chat
switches and 100 search cycles in 1,800.05 seconds.

|Resource or interaction|Observed on Oblique alone|
|---|---|
|RSS, mean / peak / last, KiB|143,044 / 143,176 / 142,984|
|PSS, mean / peak / last, KiB|129,703 / 130,483 / 130,236|
|CPU as a fraction of a single core|13.88%|
|Process samples / maximum processes / threads / descriptors|101 / 1 / 15 / 10|
|Click to observed heading p50 / p95 / p99, ms|212.15 / 700.33 / 1,008.55|
|Click mean, ms and sample variance, ms²|277.36 and 43,640.03|

The high tail includes the automation loop and screen readback. The first
paint with content took 1,457 ms and the first observed response took
2,705 ms with setup waits in the driver. Neither is a paired release
measurement. GPU presentation, missed frames, physical device latency,
an eight-hour soak and the MawGram run are all outstanding.

## Rotation repaint requests per UI pass

A local egui observer counted calls to schedule a repaint while drawing a
10 × 10 grid of 36-point rotating avatars on a synthetic 60 Hz viewport.
The same Rust test used the old boolean rotation switch on `6e1f5d9` and
the new 144 fps preference capped at the declared display refresh rate.
Both requested 16 ms on a focused visible grid.

| Window state | Calls on 6e1f5d9 | Shared animation timer |
|---|---:|---:|
| Focused, visible | 100 | 1 |
| Unfocused | 0 | 0 |
| Focused, reported occluded | 100 | 0 |

Run `cargo test --locked -p oblique --all-features -- rotation_wakeups --nocapture`
and `cargo test --locked -p oblique --all-features -- theme::cadence`.
egui can coalesce requests at a later stage. This test measures requests from
the avatar renderer only. It gives no estimate of frames presented, CPU or
memory on a device. Other inputs, video and Studio retain their own clocks.

## Matching loaded dialogs

On this guest, `dd76b68` was compared with the earlier Rust predicate
`field.to_lowercase().contains(query)`. Each sample consists of **five
queries across 10,000 synthetic titles and previews**. Both versions use
the same rows, output buffer and queries. Every sample produced the same
ordered hits. Three executions of ten ABBA groups gave 60 samples per
version and language, pinned to logical CPU 4 with other builds active.
Quantiles use nearest rank. The upper tail has few independent observations.

| Input | Earlier p50 / p95 / p99, ms | New p50 / p95 / p99, ms | Earlier / new variance, ms² | Whole-field lowercase calls per sample |
|---|---|---|---|---|
| Russian | 34.854 / 48.262 / 58.715 | 5.242 / 6.822 / 7.906 | 30.450 / 0.590 | 95,000 → 0 |
| English | 3.624 / 10.005 / 18.057 | 1.845 / 2.763 / 16.299 | 8.099 / 3.579 | 95,000 → 0 |
| Mixed Unicode | 24.809 / 44.113 / 47.740 | 13.573 / 31.158 / 36.635 | 42.946 / 34.139 | 97,500 → 12,500 |

Use Rust 1.101.0 in a clean directory for the executable.

```sh
rustc --edition 2024 -O --test crates/desktop/src/model/dialog_search.rs -o /tmp/oblique-dialog-search
for trial in 1 2 3
do
    taskset -c 4 /tmp/oblique-dialog-search --ignored --nocapture --test-threads=1
done
```

The matcher keeps no normalized copy per dialog. It uses standard string
lowercasing when context, expansion or repeated prefixes require it.
Long inputs and repeated prefixes can still take longer. This probe excludes
painting, account handling, query normalization and remote search. It
establishes neither process RAM savings nor a comparison against MawGram.

## Chat row heights and scroll anchors

The [height index](crates/desktop/src/heights.rs) stores joined one-line
messages in bit sets. The previous index (`8cb0c71`) looked up corrections in
hash tables. The first page index (`10a7d9d`) solved two correctness issues.
Growing from 1,048,577 to 1,048,578 rows had lost a correction on the
previous tail. With 65,535 rows at 303 points, the next short row had an
extent of −214 points. Accumulation in `f64` now preserves the 40-point
extent. At very large offsets, the final `f32` UI coordinate can still
round two positions to the same value.

The integrated implementation (`292d3fe`) switches to a fixed table when
a 1,024-row page exceeds 256 individual corrections. It switches back at
128. This keeps the common case sparse and avoids shifting hundreds of row
records for each edit in a dense page. Run the index regression suite with

```sh
cargo test --locked --offline -p oblique heights::tests
```

Median thread CPU time in ms on a shared Linux x86_64 guest using Rust
1.101.0, optimized standalone modules, 100,000 synthetic message heights,
six balanced blocks with two samples per implementation in each. The
modules saw the same heights and produced matching results on these
timing workloads. Replays used 2,048 windows of 18 rows each.

| Workload | 8cb0c71 | 10a7d9d | 292d3fe |
|---|---:|---:|---:|
| Grouped one-line messages, build | 30.927 | 3.586 | 3.405 |
| Grouped one-line messages, replay | 26.239 | 4.334 | 3.027 |
| Mixed lengths, replay | 29.177 | 3.503 | 4.524 |
| Tall messages, reverse traversal | 88.451 | 91.067 | 16.148 |
| Dense pages, 12,544 edits near page starts | 11.046 | 28.432 | 0.779 |
| Eight distant jumps | 0.0786 | 0.0232 | 0.0227 |
| Alternating senders, prefix trim | 0.0011 | 0.0012 | 0.0013 |

The dense variant gives up some of the intermediate version's gains for
mixed replays and sparse tail reads. The alternating-sender trim difference
is near timer overhead. Allocator requests retained by the fully measured
index went from 105,584 to 28,992 bytes for the grouped messages and from
4,456,480 to 477,968 bytes for the tall case. Sparse access to the latest
256 rows plus eight distant windows increased retained bytes from 2,904
to 3,456. Reverse insertion can involve rebuilding the allocated page index.
These are Rust microbenchmarks. The process, renderer, text layout, disk,
network and MawGram are outside the measurement. Device acceptance remains open.
