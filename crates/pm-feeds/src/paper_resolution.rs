//! The public winner flag used by Paper accounting. This does not supply
//! transaction or log evidence for any real execution or redemption.
use crate::{http, require, Error, Result};
use serde::Deserialize;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaperMarketOutcome {
    pub up_won: bool,
    pub evidence: Vec<u8>,
}

#[derive(Deserialize)]
struct Market {
    condition_id: String,
    market_slug: String,
    closed: bool,
    accepting_orders: bool,
    tokens: [Token; 2],
}

#[derive(Deserialize)]
struct Token {
    token_id: String,
    outcome: String,
    winner: bool,
}

fn winner(body: &[u8], condition: &str, slug: &str, up: &str, down: &str) -> Result<Option<bool>> {
    let market: Market =
        serde_json::from_slice(body).map_err(|_| Error::Field("paper resolution response"))?;
    require(
        market.condition_id == condition && market.market_slug == slug,
        "paper resolution market identity",
    )?;
    let found = |outcome, asset| {
        market
            .tokens
            .iter()
            .find(|token| token.outcome == outcome && token.token_id == asset)
            .ok_or(Error::Field("paper resolution outcome identity"))
    };
    let upper = found("Up", up)?;
    let lower = found("Down", down)?;
    if !market.closed || market.accepting_orders || !(upper.winner || lower.winner) {
        return Ok(None);
    }
    require(
        upper.winner != lower.winner,
        "paper resolution ambiguous winner",
    )?;
    Ok(Some(upper.winner))
}

pub fn paper_market_outcome(
    condition: [u8; 32],
    slug: &str,
    up: &str,
    down: &str,
) -> Result<Option<PaperMarketOutcome>> {
    require(
        condition != [0; 32] && up != down,
        "paper resolution request",
    )?;
    let condition = format!("0x{}", hex::encode(condition));
    let reply = http::fetch_path_proxy(
        &http::Endpoint::clob()?,
        &format!("/markets/{condition}"),
        None,
    )?;
    if reply.status != 200 {
        return Ok(None);
    }
    Ok(
        winner(&reply.body, &condition, slug, up, down)?.map(|up_won| PaperMarketOutcome {
            up_won,
            evidence: reply.body,
        }),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    use super::winner;
    use serde_json::json;

    #[test]
    fn requires_bound_assets_and_a_closed_market_with_one_winner() {
        let mut body = json!({"condition_id":"market", "market_slug":"window", "closed":true,
        "accepting_orders":false, "tokens":[
            {"token_id":"123", "outcome":"Up", "winner":false},
            {"token_id":"456", "outcome":"Down", "winner":true}
        ]});
        let parse = |row: &serde_json::Value, up| {
            winner(row.to_string().as_bytes(), "market", "window", up, "456")
        };
        assert!(matches!(parse(&body, "123"), Ok(Some(false))));
        assert!(parse(&body, "789").is_err());
        body["tokens"][0]["winner"] = json!(true);
        assert!(parse(&body, "123").is_err());
        body["closed"] = json!(false);
        assert!(matches!(parse(&body, "123"), Ok(None)));
    }
}
