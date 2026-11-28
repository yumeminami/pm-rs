//! Drop all peer/auth strings except exact validated public prices and wire hashes.
//! A parser failure poisons this connection; recovery requires a new parser/session.
use super::*;
use serde_json::value::RawValue;
pub const AUTH_RID: &str = "pm-reference-auth";
pub const PING_RID: &str = "pm-reference-ping";
fn rid(symbol: ReferenceSymbol, channel: ReferenceChannel) -> &'static str {
    match (symbol, channel) {
        (ReferenceSymbol::Btc, ReferenceChannel::Spot) => "pm-btc-spot",
        (ReferenceSymbol::Btc, ReferenceChannel::Twap) => "pm-btc-twap",
        (ReferenceSymbol::Eth, ReferenceChannel::Spot) => "pm-eth-spot",
        (ReferenceSymbol::Eth, ReferenceChannel::Twap) => "pm-eth-twap",
    }
}
#[derive(Deserialize)]
struct Probe<'a> {
    #[serde(borrow)]
    op: Option<&'a str>,
}
#[derive(Deserialize)]
struct Ack<'a> {
    #[serde(borrow)]
    op: &'a str,
    #[serde(borrow)]
    rid: Option<&'a str>,
    channel: Option<ReferenceChannel>,
    #[serde(borrow)]
    provider: Option<&'a str>,
    #[serde(borrow)]
    code: Option<&'a str>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope<'a> {
    v: u8,
    channel: ReferenceChannel,
    seq: u64,
    ts: u64,
    snapshot: Option<bool>,
    dropped: Option<u64>,
    #[serde(borrow)]
    payload: &'a RawValue,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload<'a> {
    symbol: ReferenceSymbol,
    #[serde(borrow)]
    source: &'a str,
    window_seconds: Option<u64>,
    #[serde(borrow)]
    data: Option<Vec<Point<'a>>>,
    timestamp: Option<u64>,
    #[serde(borrow)]
    full_accuracy_value: Option<&'a str>,
    #[serde(borrow)]
    value: Option<&'a RawValue>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Point<'a> {
    timestamp: u64,
    #[serde(borrow)]
    full_accuracy_value: &'a str,
    #[serde(borrow)]
    value: &'a RawValue,
}
fn json<'a, T: Deserialize<'a>>(text: &'a str) -> Result<T> {
    serde_json::from_str(text).map_err(|_| ReferenceFault::Schema)
}
fn point(at_ms: u64, exact: &str, value: &RawValue) -> Result<ReferencePoint> {
    // The approximate number is not a model input. RawValue validates JSON syntax
    // without converting the provider's exact decimal through a binary float.
    check(
        value
            .get()
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_digit() || *b == b'-'),
        ReferenceFault::Schema,
    )?;
    Ok(ReferencePoint {
        at_ms,
        exact: exact.into(),
        price_micros: reference_micros(exact)?,
    })
}
pub struct ReferenceParser {
    tracker: ReferenceTracker,
    failed: bool,
}
impl ReferenceParser {
    pub fn new(symbols: &[ReferenceSymbol]) -> Result<Self> {
        Ok(Self {
            tracker: ReferenceTracker::new(symbols)?,
            failed: false,
        })
    }
    pub fn subscriptions(&self) -> Result<Vec<String>> {
        check(
            self.tracker.authenticated && !self.failed,
            ReferenceFault::Authentication,
        )?;
        let mut result = Vec::new();
        for symbol in &self.tracker.symbols {
            for channel in [ReferenceChannel::Spot, ReferenceChannel::Twap] {
                let mut filter =
                    serde_json::json!({"symbol":symbol.as_str(),"provider":"chainlink"});
                if channel == ReferenceChannel::Twap {
                    filter
                        .as_object_mut()
                        .ok_or(ReferenceFault::Schema)?
                        .insert("window_seconds".into(), 60.into());
                }
                result.push(serde_json::json!({"op":"subscribe","rid":rid(*symbol,channel),"subscriptions":[{"channel":channel.as_str(),"filter":filter}]}).to_string());
            }
        }
        Ok(result)
    }
    pub fn ready(&self) -> bool {
        !self.failed && self.tracker.ready()
    }
    fn parse(&self, text: &str) -> Result<Option<ReferenceFact>> {
        check(
            !text.is_empty() && text.len() <= REFERENCE_FRAME_LIMIT,
            ReferenceFault::Bound,
        )?;
        let probe: Probe<'_> = json(text)?;
        if probe.op.is_some() {
            let ack: Ack<'_> = json(text)?;
            return match ack.op {
                "authed" => {
                    check(ack.rid == Some(AUTH_RID), ReferenceFault::Authentication)?;
                    Ok(Some(ReferenceFact::Authenticated))
                }
                "pong" => {
                    check(ack.rid == Some(PING_RID), ReferenceFault::Schema)?;
                    Ok(None)
                }
                "subscribed" => {
                    check(ack.provider == Some("chainlink"), ReferenceFault::Provider)?;
                    let channel = ack.channel.ok_or(ReferenceFault::Subscription)?;
                    let symbol = self
                        .tracker
                        .symbols
                        .iter()
                        .copied()
                        .find(|symbol| ack.rid == Some(rid(*symbol, channel)))
                        .ok_or(ReferenceFault::Subscription)?;
                    Ok(Some(ReferenceFact::Subscribed { symbol, channel }))
                }
                "error" => Err(match ack.code {
                    Some("auth_unavailable") => ReferenceFault::AuthUnavailable,
                    Some("auth_invalid" | "auth_required" | "chainlink_key_required") => {
                        ReferenceFault::Authentication
                    }
                    _ => ReferenceFault::PeerPolicy,
                }),
                _ => Err(ReferenceFault::Schema),
            };
        }
        let envelope: Envelope<'_> = json(text)?;
        check(envelope.v == 1, ReferenceFault::Schema)?;
        check(envelope.dropped.unwrap_or(0) == 0, ReferenceFault::Dropped)?;
        let p: Payload<'_> = json(envelope.payload.get())?;
        check(p.source == "chainlink", ReferenceFault::Provider)?;
        check(
            p.window_seconds
                == if envelope.channel == ReferenceChannel::Twap {
                    Some(60)
                } else {
                    None
                },
            ReferenceFault::Schema,
        )?;
        let snapshot = envelope.snapshot.unwrap_or(false);
        let points = if snapshot {
            check(
                p.timestamp.is_none() && p.full_accuracy_value.is_none() && p.value.is_none(),
                ReferenceFault::Schema,
            )?;
            let points = p.data.ok_or(ReferenceFault::Snapshot)?;
            check(points.len() <= REFERENCE_POINT_LIMIT, ReferenceFault::Bound)?;
            points
                .into_iter()
                .map(|p| point(p.timestamp, p.full_accuracy_value, p.value))
                .collect::<Result<Vec<_>>>()?
        } else {
            check(p.data.is_none(), ReferenceFault::Schema)?;
            vec![point(
                p.timestamp.ok_or(ReferenceFault::Schema)?,
                p.full_accuracy_value.ok_or(ReferenceFault::Precision)?,
                p.value.ok_or(ReferenceFault::Schema)?,
            )?]
        };
        Ok(Some(ReferenceFact::Data {
            frame: ReferenceFrame {
                channel: envelope.channel,
                symbol: p.symbol,
                sequence: envelope.seq,
                at_ms: envelope.ts,
                snapshot,
                points,
                raw_sha256: pm_codec::sha256(text.as_bytes()),
                raw_len: u32::try_from(text.len()).map_err(|_| ReferenceFault::Bound)?,
            },
        }))
    }
    pub fn accept(&mut self, text: &str, now_ms: u64) -> Result<Option<ReferenceFact>> {
        check(!self.failed, ReferenceFault::Schema)?;
        let result = self.parse(text).and_then(|fact| {
            if let Some(fact) = &fact {
                self.tracker.apply(fact, now_ms)?;
            }
            Ok(fact)
        });
        if result.is_err() {
            self.failed = true;
        }
        result
    }
}
