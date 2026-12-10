//! Explicit-time funds qualification; no I/O, clock, wallet or allocation.
//! A failed round never becomes a valid observation. See ENGINE_SLICE.md.
#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

pub const FRESH_SECONDS: u64 = 120;
pub const PAUSE_SECONDS: u64 = 600;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Deserialize, serde::Serialize)
)]
pub struct Amounts {
    pub cash: i64,
    pub shares: i64,
}
impl Amounts {
    pub fn nonnegative(self) -> bool {
        self.cash >= 0 && self.shares >= 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Deserialize, serde::Serialize)
)]
pub struct Reading {
    pub height: u64,
    pub hash: [u8; 32],
    pub block_time: u64,
    pub observed_at: u64,
    pub balances: Amounts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Deserialize, serde::Serialize)
)]
pub enum Fault {
    Unavailable,
    Disagree,
    Stale,
    Implausible,
    Unanchored,
    Clock,
    Mismatch,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    Open,
    Held,
    Paused,
}

/// Snapshot is read-only output. Only State's transitions can change the gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Deserialize, serde::Serialize)
)]
pub struct Snapshot {
    pub started_at: u64,
    pub as_of: u64,
    pub last: Option<Reading>,
    pub expected: Option<Amounts>,
    pub healthy_reads: u8,
    pub cash_mismatches: u8,
    pub share_mismatches: u8,
    pub recovering: bool,
    pub paused: bool,
    pub fault: Option<Fault>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Deserialize, serde::Serialize)
)]
pub struct State(Snapshot);
impl State {
    pub fn new(now: u64) -> Self {
        Self(Snapshot {
            started_at: now,
            as_of: now,
            last: None,
            expected: None,
            healthy_reads: 0,
            cash_mismatches: 0,
            share_mismatches: 0,
            recovering: true,
            paused: false,
            fault: None,
        })
    }
    pub fn snapshot(&self) -> Snapshot {
        self.0
    }
    pub fn gate(&self) -> Gate {
        if self.0.paused {
            Gate::Paused
        } else if self.0.recovering || self.0.last.is_none() {
            Gate::Held
        } else {
            Gate::Open
        }
    }
    /// Tick BEFORE observing a recovered reading: otherwise it could erase a
    /// prolonged outage without ever latching the operator-resume requirement.
    pub fn tick(&mut self, now: u64) -> bool {
        if now < self.0.as_of {
            self.0.paused = true;
            self.0.recovering = true;
            self.fail(Fault::Clock);
            return false;
        }
        self.0.as_of = now;
        let since = self.0.last.map_or(self.0.started_at, |r| r.observed_at);
        let age = now.saturating_sub(since);
        if age > FRESH_SECONDS {
            self.0.recovering = true;
            self.0.healthy_reads = 0;
            self.0.fault = Some(Fault::Stale);
        }
        if age > PAUSE_SECONDS {
            self.0.paused = true;
        }
        true
    }
    fn fail(&mut self, fault: Fault) {
        self.0.healthy_reads = 0;
        self.0.cash_mismatches = 0;
        self.0.share_mismatches = 0;
        self.0.fault = Some(fault);
    }
    pub fn observe(
        &mut self,
        now: u64,
        reading: Result<Reading, Fault>,
        expected: Option<Amounts>,
    ) {
        if !self.tick(now) {
            return;
        }
        let result = reading.and_then(|r| {
            let expected = expected.ok_or(Fault::Unanchored)?;
            self.validate(now, r, expected)?;
            Ok((r, expected))
        });
        let (reading, expected) = match result {
            Ok(pair) => pair,
            Err(fault) => {
                self.fail(fault);
                // Missing ledger provenance cannot be covered by stale funds.
                if fault == Fault::Unanchored {
                    self.0.recovering = true;
                }
                return;
            }
        };
        self.0.last = Some(reading);
        self.0.expected = Some(expected);
        self.0.cash_mismatches = streak(
            self.0.cash_mismatches,
            reading.balances.cash != expected.cash,
        );
        self.0.share_mismatches = streak(
            self.0.share_mismatches,
            reading.balances.shares != expected.shares,
        );
        if self.0.cash_mismatches > 0 || self.0.share_mismatches > 0 {
            self.0.healthy_reads = 0;
            self.0.fault = Some(Fault::Mismatch);
            if self.0.cash_mismatches >= 2 || self.0.share_mismatches >= 2 {
                self.0.recovering = true;
            }
        } else {
            self.0.healthy_reads = self.0.healthy_reads.saturating_add(1).min(2);
            self.0.fault = None;
            if self.0.healthy_reads >= 2 {
                self.0.recovering = false;
            }
        }
    }
    fn validate(&self, now: u64, r: Reading, expected: Amounts) -> Result<(), Fault> {
        if r.observed_at != now || r.block_time > now {
            return Err(Fault::Clock);
        }
        if now.saturating_sub(r.block_time) > FRESH_SECONDS || r.hash == [0; 32] {
            return Err(Fault::Stale);
        }
        if !r.balances.nonnegative() || !expected.nonnegative() {
            return Err(Fault::Implausible);
        }
        if let Some(old) = self.0.last {
            if r.height < old.height || r.block_time < old.block_time {
                return Err(Fault::Stale);
            }
            if r.height == old.height
                && (r.hash != old.hash
                    || r.balances != old.balances
                    || r.block_time != old.block_time)
            {
                return Err(Fault::Disagree);
            }
            if let Some(prior) = self.0.expected {
                if !plausible(
                    old.balances.cash,
                    r.balances.cash,
                    prior.cash,
                    expected.cash,
                ) || !plausible(
                    old.balances.shares,
                    r.balances.shares,
                    prior.shares,
                    expected.shares,
                ) {
                    return Err(Fault::Implausible);
                }
            }
        }
        Ok(())
    }
    /// The caller journals a bounded operator approval reference before applying
    /// this transition. Healthy samples alone cannot clear a latched pause.
    pub fn resume(&mut self, now: u64) -> bool {
        if !self.tick(now) || !self.0.paused || self.0.recovering || self.0.healthy_reads < 2 {
            return false;
        }
        self.0.paused = false;
        true
    }
    /// Debts include open reservations, provisional outgoing money and finalized
    /// outgoing money after the sample's block. Never add incoming money here.
    pub fn available(&self, ledger: Amounts, debts: Amounts) -> Option<Amounts> {
        if self.gate() != Gate::Open || !ledger.nonnegative() || !debts.nonnegative() {
            return None;
        }
        let chain = self.0.last?.balances;
        Some(Amounts {
            cash: ledger
                .cash
                .min(chain.cash.saturating_sub(debts.cash).max(0)),
            shares: ledger
                .shares
                .min(chain.shares.saturating_sub(debts.shares).max(0)),
        })
    }
}
fn streak(old: u8, mismatch: bool) -> u8 {
    if mismatch {
        old.saturating_add(1).min(2)
    } else {
        0
    }
}
fn plausible(old: i64, new: i64, expected_old: i64, expected_new: i64) -> bool {
    // All operands are nonnegative i64. Unsigned differences also remain
    // defined at the endpoints, without a signed abs(MIN) panic path.
    let change = new.abs_diff(old);
    let explained = expected_new.abs_diff(expected_old);
    change <= explained.saturating_add(old.unsigned_abs() / 2)
}

#[cfg(test)]
mod tests;
