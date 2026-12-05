//! Trigger the post-window low-price control. The account enforces a hard
//! 300-pip paid cap. Missing qualifying prints suppress entries. Rejected:
//! executing against the trigger print itself.
use super::*;

pub struct S034;
impl Strategy for S034 {
    metadata!("S034", Control, Take, ReportOnly, BOTH);
    fn on_trade(&mut self, ctx: &Ctx, print: &Print) -> Option<Intent> {
        let w = ctx.for_token(print.token)?;
        (ctx.elapsed(w.id)? >= 300 && print.price_pips <= 300).then_some(Intent::Take {
            token: print.token,
            p_model_ppm: None,
        })
    }
}
