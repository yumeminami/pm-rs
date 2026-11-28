//! Read-only inspection of a known public CTF V2 execution; no account journal.
use pm_types::{InstrumentId, Side};
use pm_venue::{fetch_receipt, verify_receipt, ExpectedReceipt, CTF_EXCHANGE};

fn bytes<const N: usize>(value: &str) -> Result<[u8; N], Box<dyn std::error::Error>> {
    let value = hex::decode(value.strip_prefix("0x").ok_or("expected 0x hex")?)?;
    value.try_into().map_err(|_| "hex width".into())
}
fn inspect() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [tx, order, wallet, token, side, a, b] = args.as_slice() else {
        return Err("TX_HASH ORDER_HASH MAKER_WALLET TOKEN BUY|SELL RPC_A RPC_B".into());
    };
    let proof = fetch_receipt(&[a.clone(), b.clone()], bytes(tx)?)?;
    let expected = ExpectedReceipt {
        order_hash: bytes(order)?,
        wallet: bytes(wallet)?,
        exchange: bytes(CTF_EXCHANGE)?,
        instrument: InstrumentId::from_decimal_str(token).map_err(|_| "token")?,
        side: match side.as_str() {
            "BUY" => Side::Buy,
            "SELL" => Side::Sell,
            _ => return Err("side".into()),
        },
        builder: [0; 32],
        metadata: [0; 32],
    };
    let fill = verify_receipt(&proof, &expected)?;
    println!(
        "{}",
        serde_json::json!({"transaction":format!("0x{}",hex::encode(fill.transaction)),"block":fill.block_number,"collateral_micros":fill.collateral_micros,"quantity_micros":fill.quantity_micros,"cash_fee_micros":fill.cash_fee_micros,"logs":fill.log_indices,"evidence":proof})
    );
    Ok(())
}
fn main() {
    if let Err(error) = inspect() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
