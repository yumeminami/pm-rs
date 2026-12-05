//! Follow tagged BUY prints in replay. The account delays the signal by one
//! second. Untagged prints are ignored. Rejected: inferring wallet identities.
use super::*;

pub struct S018;
impl Strategy for S018 {
    metadata!("S018", Control, Take, ReportOnly, BOTH);
    fn on_trade(&mut self, _: &Ctx, print: &Print) -> Option<Intent> {
        (print.side == TakerSide::Buy && print.wallet_tag.is_some()).then_some(Intent::Take {
            token: print.token,
            p_model_ppm: None,
        })
    }
}
