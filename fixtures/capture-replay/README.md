# Frozen synthetic capture

An eight-second capture from `scripts/smoke_capture_replay.py`, with independent
loopback HTTP/WebSocket peers. All reference observations, trades and credentials
were synthetic. The recorder retained no credential canaries. The ephemeral
localhost endpoints in `source-config.json` are provenance, not running services.

The tape contains 93 capture entries, a deliberate invalid book frame, a book
reconnect and a reference sequence gap/reconnect. The fixed parameter document
and synthetic opening cash of 200,000,000 micros produce 130 owner events,
93 ready model comparisons and 508 conditional policy comparisons. Both profiles
match the pinned Python functions and the digest in `expected.json`.

```sh
python3 scripts/replay_capture.py fixtures/capture-replay/capture \
  --parameters fixtures/capture-replay/parameters.json \
  --output /tmp/new-frozen-replay --diagnostic
```

This command uses the default Release binaries and requires no network or keys.
Hashes of the original tape/config/parameters/expectation are in `manifest.json`.
The archive is read-only; journals/audits go into the new output directory.
The synthetic provisional fill is not settlement, calibrated execution or a
trading result. This fixture is not FVM's private strategy or real market data.
