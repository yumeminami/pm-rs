# Local r4 source reference

These exact bytes were found in the user's local source-audit directory on
2026-11-28. [provenance.json](provenance.json) records paths, sizes and SHA-256.
They are not verified as the current remote deployment. The separately labelled
`older_strategy_instances.json` comes from an older local directory; the current
RSI override file and remote source/config identity are still missing.

Do not run these service entrypoints as tests. The comparison scripts verify all
hashes, then AST-extract only the original CDF, selected Chainlink history methods,
`cl_model`, `cancel_all`, `valid_fv`, `room`, `quote` and `taker_check`. Clocks and
books are explicit; SQLite contains synthetic in-memory positions. No feed
threads, source databases, credentials or service modules are imported.

The source's matcher is not a real-fill oracle. Its fee formula, market-text
predicate and runtime defaults are historical observations, not current venue
specifications or the user's effective settings. See
[migration contracts](../../../docs/STRATEGY_PORT.md).
