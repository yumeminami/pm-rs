//! Trade the strike-distance model for BTC and ETH or the ETH-only variant.
//! Incomplete inputs suppress entries. Rejected: separate model code for S010.
use super::*;

pub struct S009 {
    eth_only: bool,
    pub z0_ppm: u32,
}
impl S009 {
    pub const fn btc_eth() -> Self {
        Self {
            eth_only: false,
            z0_ppm: 1_000_000,
        }
    }
    pub const fn eth() -> Self {
        Self {
            eth_only: true,
            z0_ppm: 1_000_000,
        }
    }
}
impl Strategy for S009 {
    fn id(&self) -> StrategyId {
        if self.eth_only {
            StrategyId("S010")
        } else {
            StrategyId("S009")
        }
    }
    fn spec(&self) -> &StrategySpec {
        static MULTI: StrategySpec =
            StrategySpec::new(Tier::Paper, Style::Take, GateMode::Enforce, BOTH);
        static ETH: StrategySpec =
            StrategySpec::new(Tier::Paper, Style::Take, GateMode::Enforce, &[Asset::Eth]);
        if self.eth_only {
            &ETH
        } else {
            &MULTI
        }
    }
    fn on_tick(&mut self, ctx: &Ctx, id: WindowId) -> Option<Intent> {
        if !self.spec().assets.contains(&id.asset) || !(60..=200).contains(&ctx.elapsed(id)?) {
            return None;
        }
        let w = ctx.window(id)?;
        let score = z(ctx, w)?;
        if score.unsigned_abs() < u64::from(self.z0_ppm) {
            return None;
        }
        take_side(ctx, w, score >= 0, score, 8500)
    }
}
