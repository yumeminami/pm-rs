# Source-backed strategy component validation

This is a local implementation/validation record against base `493becd`, on
macOS arm64 with Rust 1.93.0. It does not certify the current remote deployment,
a complete strategy runtime, matching calibration or production readiness.

## Source and implemented scope

[Pinned local source](../../../fixtures/strategy/r4-local/README.md) was found in
the user's source-audit directory after the previous paper milestone. Its manifest
records exact bytes/hashes. The current RSI overrides and remote source/config
revision remain unverified. The older configuration is labelled separately.

The pure `pm-oms::strategy` components implement the source's timestamp-aware
reference, volatility and locked integral; fixed-point fair value and shrink;
shared unresolved portfolio room; visible-bid maker quote/keep/cancel decisions;
and WVM latency, fee/edge and FOK eligibility. The offline engine adapters expose
bounded batch comparisons, not a trading service. A FOK proposal does not book a
fill. See [design and reproduction](../../STRATEGY_PORT.md).

## Results

- **1,047 model inputs:** 1,035 ready, 9 unavailable, 3 explicitly outside the
  Rust price contract. Ordinary ready cases differ from the pinned Python by at
  most 3.1e-11 probability. The 126 near-constant histories also have an independent
  60-digit Decimal closed-form check; Rust's maximum deviation is 2.2048e-8.
- **1,409 policy inputs:** 1,405 match the source decision reason; four named
  boundary differences are required exactly. Executable quantities are floored
  to share micros; the largest observed source quantity difference is below one
  share micro. Fixtures include fees, unresolved other markets, pending and
  cancel-pending orders, realized losses, queue preservation and FOK failures.
- **Debug/release:** complete Rust output hashes and normalized comparison
  reports are identical. Each profile passes 23 process-level schema/file-bound
  checks. Eleven independent Rust tests cover numerical regression, conservation,
  shared Up/Down capacity, cancellation timing and causal execution proposals.
- **Existing paths:** default CI passes 403 workspace tests plus 73 fault-process
  tests. Paper CI passes 421 workspace and 111 selected release tests, two release
  process profiles and three fault profiles including real SIGKILL recovery.
  Two pre-existing opt-in long tests remain ignored.
- **Dependencies:** default and `strategy` are 16 direct / 100 total / 86 external
  packages. No dependency was added. The pre-existing paper/market-stream
  experimental dependency exception is unchanged.

These are local CI-script results. Linux, actual venue execution, sustained
latency/resource/soak qualification and an independent human audit were not run.
The separate market-stream process suite was not rerun in this change; the paper
suite exercises its feature's workspace tests and loopback input path.

## Differences are evidence, not hidden mismatches

The initial all-10^12 numerical implementation failed near-constant input probes.
It was replaced before commit by 10^19 internal log/volatility calculations,
reciprocal symmetry and log1p near one, bounded variance scaling, retained price
product remainders and long division for z. Probabilities remain 10^12 integers.
Reported volatility may round to zero while the internal model retains it.

The original Python also loses precision in these extreme histories. Thirty-six
near-constant inputs differ from Python by more than 1e-7 probability; the maximum
observed difference is about 0.00131. Each is listed with its independent Decimal
error in the model reports. This does not establish a universal error bound or a
claim about real market PnL.

The four policy differences are decimal ties-to-even price rounding, exact decimal
edge equality, refusal of sub-micro share quantities, and rejection of future
taker depth. Each has explicit expected Python and Rust outcomes. Rust does not
silently reproduce the source's missing future-depth check.

## Records and remaining work

- [Validation metadata](validation.json): host, check counts, binary/log/patch
  hashes and limitations.
- [Model debug](model-debug.json) and [release](model-release.json): readiness,
  observed errors, all 36 low-volatility differences and input/output hashes.
- [Policy debug](policy-debug.json) and [release](policy-release.json): decision
  counts, four boundary differences, quantity errors and input/output hashes.
- [Paper release regression](paper-release.json) and
  [fault regression](paper-fault.json): existing execution/recovery checks.

The strategy still needs a shared Up/Down account and journal owner, paired books,
public RTDS ingestion, window discovery/rollover, pinned effective configuration,
deterministic strategy resimulation and recorded real input/fill comparisons.
Its standalone `pm-strategy` package remains outstanding; the current OMS module
is an explicit staging choice. The production placement gate remains closed.
