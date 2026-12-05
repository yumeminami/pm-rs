//! Supply the observed price as the model for the rejection control. Missing
//! qualifying BUY prints suppress the check. Rejected: passing this negative
//! control after a favourable quote change.
use super::*;

pub struct S035;
impl Strategy for S035 {
    metadata!("S035", Control, Take, Enforce, BOTH);
    fn on_trade(&mut self, ctx: &Ctx, print: &Print) -> Option<Intent> {
        let w = ctx.for_token(print.token)?;
        if ctx.elapsed(w.id)? < 270
            || print.side != TakerSide::Buy
            || !(9000..=9900).contains(&print.price_pips)
        {
            return None;
        }
        Some(Intent::Take {
            token: print.token,
            p_model_ppm: Some(print.price_pips.checked_mul(100)?),
        })
    }
}
