//! Offline observations from the real policy loop, verified by ordinary resimulation.
use super::{config::Leg, owner::Owner, state::State};
use crate::{require, strategy_runtime as rt, Error, Result};
use pm_oms::strategy as s;
use rt::Runtime;
use serde_json::{json, Value};
use std::{fs, io::Write, path::Path};

const OUTPUT_LIMIT: u64 = 256 * 1024 * 1024;
struct Output<W> {
    writer: W,
    bytes: u64,
    models: u64,
    policies: u64,
}
impl<W: Write> Output<W> {
    fn row(&mut self, row: Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(&row)?;
        bytes.push(b'\n');
        let size = u64::try_from(bytes.len()).map_err(|_| Error::Invalid("audit row size"))?;
        let next = self
            .bytes
            .checked_add(size)
            .ok_or(Error::Invalid("audit size overflow"))?;
        require(next <= OUTPUT_LIMIT, "paired audit output bound")?;
        self.writer.write_all(&bytes)?;
        self.bytes = next;
        Ok(())
    }
}
struct Observed<'a, W> {
    state: &'a mut State,
    output: &'a mut Output<W>,
}
fn outcome(value: s::Outcome) -> &'static str {
    match value {
        s::Outcome::Up => "Up",
        s::Outcome::Down => "Down",
    }
}
impl<W: Write> Observed<'_, W> {
    fn policy(
        &mut self,
        lane: &rt::Lane,
        ctx: s::Context,
        request: Value,
        decision: Value,
    ) -> Result<()> {
        let positions: Vec<_> = lane
            .positions
            .iter()
            .map(|p| {
                json!({
            "market":p.market,"up_micros":p.up_micros,"down_micros":p.down_micros,
            "cost_micros":p.cost_micros})
            })
            .collect();
        let reservations: Vec<_> = lane
            .reservations
            .iter()
            .map(|r| {
                json!({
            "id":r.id,"market":r.market,"outcome":outcome(r.outcome),
            "remaining_micros":r.remaining_micros,"unit_cost_ppt":r.unit_cost_ppt,
            "cancel_ready_ms":r.cancel_ready_ms})
            })
            .collect();
        let limits = lane.params.limits();
        let kind = request
            .get("kind")
            .and_then(Value::as_str)
            .ok_or(Error::Invalid("audit request"))?;
        let case = json!({
            "id":format!("{}-{}-{}-{kind}",self.state.sequence,ctx.market,outcome(ctx.outcome)),
            "context":{"market":ctx.market,"outcome":outcome(ctx.outcome),"now_ms":ctx.now_ms,
                "fair_value_ppt":ctx.fair_value_ppt,"fair_value_at_ms":ctx.fair_value_at_ms},
            "portfolio":{"positions":positions,"reservations":reservations,"realized_micros":0},
            "book":{"bid_pips":lane.book.bid_pips,"ask_pips":lane.book.ask_pips,
                "bid_size_micros":lane.book.bid_size_micros,"ask_size_micros":lane.book.ask_size_micros,
                "depth_at_ms":lane.book.depth_at_ms},
            "limits":{"market_net_micros":limits.market_net_micros,"market_cost_micros":limits.market_cost_micros,
                "total_net_micros":limits.total_net_micros,"total_cost_micros":limits.total_cost_micros},
            "request":request});
        self.output.row(
            json!({"kind":"policy","sequence":self.state.sequence,"case":case,"decision":decision}),
        )?;
        self.output.policies = super::add(self.output.policies, 1)?;
        Ok(())
    }
}
impl<W: Write> Runtime for Observed<'_, W> {
    fn valuations(&mut self) -> Result<Vec<rt::Valuation>> {
        let values = self.state.valuations()?;
        for (m, v) in self.state.config.markets.iter().zip(&values) {
            let held = matches!(
                v.reason.as_str(),
                "paused" | "outside_quote_window" | "paired_book_coverage"
            );
            let case = if held {
                None
            } else {
                let r = self
                    .state
                    .references
                    .get(&m.symbol)
                    .ok_or(Error::Invalid("audit reference"))?;
                let book = self.state.book(m.id, Leg::Up)?;
                Some(json!({"id":format!("{}-{}-model",self.state.sequence,m.id),
                    "now_ms":self.state.now,"start_s":m.start_s,"duration_s":300,
                    "spot":r.spot,"twap":r.twap,
                    "shrink_ppt":self.state.params_for_market(m.id)?.shrink_ppt,
                    "bid_pips":book.bid_pips,"ask_pips":book.ask_pips}))
            };
            self.output.row(
                json!({"kind":"model","sequence":self.state.sequence,"market":m.id,
                "symbol":m.symbol,"case":case,"valuation":v}),
            )?;
            self.output.models = super::add(self.output.models, 1)?;
        }
        Ok(values)
    }
    fn lane(&self, market: u64, leg: Leg) -> Result<Option<rt::Lane>> {
        self.state.lane(market, leg)
    }
    fn apply(&mut self, market: u64, leg: Leg, operation: &rt::Op) -> Result<()> {
        self.state.apply(market, leg, operation)
    }
    fn observe_maker(
        &mut self,
        lane: &rt::Lane,
        ctx: s::Context,
        d: s::MakerDecision,
    ) -> Result<()> {
        self.policy(lane, ctx, json!({"kind":"maker","delta_ppt":lane.params.delta_ppt,
            "min_edge_ppt":lane.params.maker_edge_ppt,"base_qty_micros":lane.params.base_qty_micros,
            "old_maker":lane.old_maker,"expires_ms":lane.market.quote_end_s.checked_mul(1000).ok_or(Error::Invalid("audit expiry"))?}),
            crate::strategy_decision_cli::maker_decision(d))
    }
    fn observe_taker(
        &mut self,
        lane: &rt::Lane,
        ctx: s::Context,
        d: s::TakerDecision,
    ) -> Result<()> {
        self.policy(lane, ctx, json!({"kind":"taker","fee_rate_ppt":lane.params.fee_rate_ppt,
            "min_edge_ppt":lane.params.taker_edge_ppt,"base_qty_micros":lane.params.base_qty_micros,
            "old_maker":lane.old_maker,"already_taken":lane.taken,
            "pending":lane.pending.map(|p|json!({"reservation_id":p.reservation_id,"limit_pips":p.limit_pips,"ready_ms":p.ready_ms}))}),
            crate::strategy_decision_cli::taker_decision(d))
    }
}
pub(super) fn run(dir: &Path, path: &Path) -> Result<String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    require(
        !parent.canonicalize()?.starts_with(dir.canonicalize()?),
        "audit output must be outside journal",
    )?;
    // create_new preserves existing files and rejects final-component symlinks.
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    let result = (|| {
        let mut output = Output {
            writer: std::io::BufWriter::new(file),
            bytes: 0,
            models: 0,
            policies: 0,
        };
        output.row(
            json!({"kind":"header","version":1,"scope":"paired-conditional-policy-audit",
            "independent_python_runtime":false,"fill_calibrated":false}),
        )?;
        let owner = Owner::load_using(dir, true, &mut |state| {
            let decisions = rt::decide(&mut Observed {
                state,
                output: &mut output,
            })?;
            output.row(
                json!({"kind":"decisions","sequence":state.sequence,"at_ms":state.now,
                "parameters_sha256":state.parameter_hash()?,"decisions":decisions}),
            )?;
            Ok(decisions)
        })?;
        let complete = json!({"kind":"complete","version":1,"resimulated":true,
            "sequence":owner.state.sequence,"state_sha256":hex::encode(owner.state.digest()?),
            "models":output.models,"policies":output.policies});
        output.row(complete.clone())?;
        output.writer.flush()?;
        output.writer.get_ref().sync_all()?;
        Ok(serde_json::to_string(&complete)?)
    })();
    if result.is_err() {
        // A kill or filesystem failure can still leave an incomplete artifact;
        // the consumer requires a successful exit and the completion footer.
        let _ = fs::remove_file(path);
    }
    result
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects
    )]
    use super::*;
    #[test]
    fn output_limit_and_io_failure_cannot_be_reported_as_a_complete_row() {
        let mut out = Output {
            writer: Vec::new(),
            bytes: OUTPUT_LIMIT,
            models: 0,
            policies: 0,
        };
        assert!(out.row(json!({"kind":"complete"})).is_err());
        assert!(out.writer.is_empty());
        struct Failed;
        impl Write for Failed {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("injected"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut out = Output {
            writer: Failed,
            bytes: 0,
            models: 0,
            policies: 0,
        };
        assert!(out.row(json!({"kind":"complete"})).is_err());
        assert_eq!(out.bytes, 0);
    }
}
