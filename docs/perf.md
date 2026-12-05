# Performance and resource budget

The engineering audit used an Apple Silicon M5 Mac. The remediation recheck used a release arm64 daemon with an isolated home and synthetic IPA. Measurements use decimal MB unless the unit is MiB or KiB.

| Scenario | Audit baseline | Remediation | Method |
|---|---:|---:|---|
| 200 MiB IPA pipeline peak RSS | 220.4 MB | 13.37–13.40 MB | Three local ad-hoc exports with the minimum-OS patch, measured by `/usr/bin/time -l` |
| 200 MiB IPA pipeline elapsed time | 0.707 s | 0.94 s | Different synthetic fixtures. Elapsed time is descriptive. |
| Empty refresh | about 9.27 MB | 9.31 MB, 0.01 s | `/usr/bin/time -l quantloadlyd refresh --force` |
| Repeated daemon inspection | 0 leaked bytes on exercised paths | 0 leaked bytes and 14 open file descriptors throughout 20 inspections | `leaks --list` and `lsof` against a separate socket daemon |

The 200 MiB pipeline target is under 150 MB peak RSS. The previous audit recorded 118 MB GUI RSS and 46–48 MB physical footprint, as well as 82 MB RSS and 18 MB physical footprint for the resident Swift helper. Those GUI and helper results were not remeasured for remediation. The 0 MB idle target applies after the Rust daemon process exits.

## Background and hot-path pass

- The resident Swift helper polls normal Auto-Refresh every 300 seconds instead of 60–120 seconds, still checks every 30 seconds in the 1-minute test mode, and does not poll at all when Auto-Refresh is disabled.
- Device enumeration is cached for one second across the daemon; Local Mac UDID lookup is cached for the process lifetime.
- The Apple ID pipeline reuses the patched bundle's plugin list instead of scanning the whole app a second time.
- IPA packing skips per-entry path canonicalization unless the output is actually inside the staging tree.

Release arm64 measurements, same machine and synthetic fixtures as above:

| Scenario | Before pass | After pass |
|---|---:|---:|
| Launch + hello + settings, p50 | 16.88 ms | 15.11 ms |
| Warm hello, p50 | 0.02 ms | 0.02 ms |
| Small IPA inspection, p50 | 0.55 ms | 0.50 ms |
| 200 MiB export elapsed | 1.06 s | 1.05 s |
| 200 MiB export peak RSS | 13.04 MB | 13.07 MB |
| Idle CPU over 0.5 s | 0.03 s | 0.02 s |

Timing is descriptive on one machine. The background target was reduced wakeups and CLI process churn, not a change in refresh semantics.

## IPA preview and Swift response framing

Apple M5, arm64 release daemon, compared with commit `a7c76f4`. All files were synthetic. The Swift comparison used the same daemon binary for both clients, alternated client order, and discarded the first inspection of each process.

| Scenario | Samples per version | Before, p50 / p95 | After, p50 / p95 |
|---|---:|---:|---:|
| Swift `inspectIPA`, 4 MiB PNG icon and about 5.6 MB of JSON | 30 | 7061.38 / 9451.84 ms | 14.02 / 16.38 ms |
| Daemon `ipa.inspect`, 200 MiB IPA with stored media | 10 | 40.40 / 52.64 ms | 17.10 / 18.89 ms |
| Daemon `ipa.inspect`, small IPA | 20 | 0.53 / 0.71 ms | 0.44 / 0.51 ms |
| Ad-hoc export, 200 MiB IPA | 3 | 1.04 s median | 1.05 s median |

The Swift reader now scans only bytes from the current read. The previous reader scanned the accumulated prefix again for each 4 KiB read. For a frame of `n` bytes and a fixed read size `b`, the old delimiter search can inspect `O(n²/b)` bytes, while the new reader inspects `O(n)`. The roughly 504-fold measured median improvement applies to the large Swift response scenario.

During inspection the daemon verifies each ZIP payload and avoids writing unrelated large media to the temporary tree. The full extraction path handles linking and atypically named executables when their contents are needed. Export timing includes full extraction, signing, and repacking.

Run the daemon benchmark once with each release daemon binary. For the Swift comparison, both versions use the same daemon binary.

```sh
python3 tests/audit/measure_daemon.py target/release/quantloadlyd
python3 tests/audit/measure_daemon.py target/release/quantloadlyd \
    --swift-baseline a7c76f4 --swift-samples 10
```
