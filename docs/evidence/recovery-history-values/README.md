# Verified value reuse: owner recovery passes, service Debug remains open

This is the intermediate result. The subsequent
[page-resolution change](../recovery-history-pages/README.md) closes the local
Debug/Release service gate without changing its deadlines; the failure below
is retained as the measured basis for that change.

The bounded decoded-value cache and single-encoding close path preserve complete
reference output on both retained journals. See the
[contract](../../AUTHENTICATED_HISTORY_VALUES.md), [validation.json](validation.json)
and individual result files. No deadlines, optimization levels or digest inputs
were changed. Every lookup still verifies the current historical index.

| Retained corpus / profile | Info | Resimulation | Result |
| --- | ---: | ---: | --- |
| 25,621,689-byte owner, Release | 5.949 s | 5.501 s | exact output, unchanged journal |
| Same owner, Debug | 52.612 s | 52.084 s | exact output, unchanged journal |
| 32,011,192-byte service, Release | 8.616 s | 8.628 s | exact output, unchanged journal |
| Same service, Debug | >60 s | not run | deadline exceeded, unchanged journal |

The owner reference is the original frozen Release binary's complete output
(`adc2ec7f…`); the service reference is [service-reference.json](service-reference.json)
(`ac401adb…`), produced by that same pre-optimization binary in 14.633 s.
Binary and journal hashes are recorded in each case's results.json. The `.time`
files contain OS resource counters. These are single warm-filesystem runs with
no simultaneous build or profiler, not latency percentiles or cold-boot claims.

The initial Debug failure and the complete pre-optimization Release service
acceptance remain in [execution retention evidence](../authenticated-execution-retention/README.md).
The new binaries have not yet passed the complete Debug/Release service scenario.

A separate diagnostic of the service journal completes in 75.142 s, preserving
the same output. At 55 s, 2,937 of 3,591 samples are under discovery-page preview;
1,589 are under historical lookup and 1,261 under order restoration. JSON parse
has fallen to 47 samples. The same page repeatedly resolves the same archived
order for its individual allocations. See [profile result](service-profile.json)
and [compressed sample](service-sample-55.txt.gz). This diagnostic is not a passed
60-second acceptance result.

The configuration checks include all-feature library tests in both profiles,
the focused history/store tests, all-feature/default Clippy, paired-paper-only
compilation and core/layer/design/format checks. Counts and log hashes are in
validation.json; groups overlap. The full baseline workspace/process matrix is
recorded with the execution feature. Linux and live qualification remain open.

Reproduce each comparison with `scripts/measure_automation_recovery.py`, using
the same stopped synthetic account, frozen binary and complete reference stdout.
Leave the default timeout at 60 seconds. Run compilation and CPU sampling
separately from the measurements.
