//! Read one authenticated trade page for an explicitly supplied known order.
//! Outputs only the sanitized projection; never creates credentials or sends orders.
use std::{
    fs,
    io::Read,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [file, hash, wallet, token, side, cursor] = args.as_slice() else {
        return Err("usage: trades CREDENTIALS_FILE ORDER_HASH MAKER_WALLET TOKEN BUY|SELL CURSOR (initial MA==)".into());
    };
    let path = Path::new(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
            return Err("credential file must be private (0600)".into());
        }
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(4097).read_to_end(&mut bytes)?;
    let credentials = pm_venue::ApiCredentials::from_json(&bytes)?;
    fn fixed<const N: usize>(text: &str) -> Result<[u8; N], Box<dyn std::error::Error>> {
        hex::decode(text.strip_prefix("0x").ok_or("hex prefix")?)?
            .try_into()
            .map_err(|_| "hex width".into())
    }
    let expected = pm_venue::ExpectedOrder {
        hash: fixed(hash)?,
        owner: credentials.owner(),
        wallet: fixed(wallet)?,
        instrument: pm_types::InstrumentId::from_decimal_str(token).map_err(|_| "token")?,
        side: match side.as_str() {
            "BUY" => pm_types::Side::Buy,
            "SELL" => pm_types::Side::Sell,
            _ => return Err("side".into()),
        },
    };
    let page = pm_venue::fetch_trade_page(
        "https://clob.polymarket.com/",
        &credentials,
        &expected,
        cursor,
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
    )?;
    println!("{}", serde_json::to_string_pretty(&page)?);
    Ok(())
}
