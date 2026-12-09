//! Drive the empirical fill adapter through the same account used by the engine.
//! The time, market evidence and calibration are explicit replay inputs.
use crate::calibrated_paper::MakerCohort;
use crate::{
    account::{ExecutionAccount, ExecutionFact, Record},
    require, Error, Result,
};
use pm_ledger::{Evidence, Execution, ExecutionKey, Settlement};
use pm_oms::{
    sim::{collateral, CalibratedOrder, CalibratedResult, CalibratedSample},
    strategy::{Book, Outcome, PaperAction, PaperRole},
    OrderEvent, OrderState,
};
use pm_risk::{Hold, OrderRisk};
use pm_types::{InstrumentId, Intent, IntentId, Micros, OrderType, Price, Qty, Side, UnixSeconds};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;

pub(super) mod store;

const TAKER_ARRIVAL_DEPTH_AGE_MS: u64 = 750;

fn fresh_taker_depth(received_ms: u64, submitted_ms: u64, observed_ms: u64) -> bool {
    received_ms >= submitted_ms
        && observed_ms
            .checked_sub(received_ms)
            .is_some_and(|age| age <= TAKER_ARRIVAL_DEPTH_AGE_MS)
}

#[derive(Clone)]
struct Pending {
    simulator: CalibratedOrder,
    submitted_ms: u64,
    fee_rate_ppm: u32,
    nominal_fee_rate_ppm: u32,
    full_taker: bool,
}
impl crate::account::Context for Pending {}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    Maker,
    Taker,
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "UPPERCASE")]
enum Direction {
    Buy,
    Sell,
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Quote {
    bid_pips: Option<u32>,
    ask_pips: Option<u32>,
    depth_at_ms: Option<u64>,
}
impl From<Quote> for Book {
    fn from(value: Quote) -> Self {
        Self {
            bid_pips: value.bid_pips,
            ask_pips: value.ask_pips,
            depth_at_ms: value.depth_at_ms,
            ..Self::default()
        }
    }
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    recorded_size_micros: i64,
    recorded_fill_micros: i64,
    delay_ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    fractional_delay_ms: bool,
    refused: bool,
}
impl From<CalibratedSample> for Sample {
    fn from(sample: CalibratedSample) -> Self {
        Self {
            recorded_size_micros: sample.recorded_size_micros,
            recorded_fill_micros: sample.recorded_fill_micros,
            delay_ms: sample.delay_ms,
            fractional_delay_ms: sample.fractional_delay_ms,
            refused: sample.refused,
        }
    }
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Input {
    Order {
        token: String,
        side: Direction,
        role: Role,
        price_pips: u32,
        size_micros: i64,
        end_ms: u64,
        quote: Quote,
        maker_sample: Option<Sample>,
        fee_rate_ppm: u32,
        full_taker: bool,
        #[serde(default)]
        immediate_taker: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        taker_delay_ms: Option<u64>,
    },
    Poll {
        quote: Quote,
        executable_top: Option<(u32, i64)>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        executable_depth_at_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        delivery_rejected: bool,
    },
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Point {
    at_ms: u64,
    id: u64,
    input: Input,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tape {
    cash_micros: i64,
    tokens: Vec<String>,
    events: Vec<Point>,
}

fn ceil(value: i128, divisor: i128) -> Result<i64> {
    let adjustment = divisor.saturating_sub(1);
    let result = value
        .checked_add(adjustment)
        .and_then(|n| n.checked_div(divisor))
        .ok_or(Error::Invalid("paper calibration fee range"))?;
    i64::try_from(result).map_err(|_| Error::Invalid("paper calibration fee range"))
}

fn candidate(
    account: &mut ExecutionAccount<Pending>,
    point: Point,
    cohort: Option<(&MakerCohort, &str)>,
) -> Result<Value> {
    let at_ms = point.at_ms;
    let id = IntentId::new(point.id)?;
    match point.input {
        Input::Order {
            token,
            side,
            role,
            price_pips,
            size_micros,
            end_ms,
            quote,
            maker_sample,
            fee_rate_ppm,
            full_taker,
            immediate_taker,
            taker_delay_ms,
        } => {
            require(fee_rate_ppm <= 1_000_000, "paper fee rate")?;
            let side = match side {
                Direction::Buy => Side::Buy,
                Direction::Sell => Side::Sell,
            };
            let maker = matches!(role, Role::Maker);
            require(
                taker_delay_ms.is_none_or(|delay| {
                    !maker && !immediate_taker && (1..=10_000).contains(&delay)
                }),
                "paper taker delay",
            )?;
            let role = if maker {
                PaperRole::Maker
            } else {
                PaperRole::Taker
            };
            let instrument = InstrumentId::from_decimal_str(&token)?;
            let intent = Intent::new(
                id,
                instrument,
                side,
                Price::new(price_pips),
                Qty::new(size_micros)?,
                if maker {
                    OrderType::Gtd
                } else {
                    OrderType::Fak
                },
                UnixSeconds::new(if maker { end_ms.div_ceil(1000) } else { 0 }),
            )?;
            let nominal_fee_rate_ppm = fee_rate_ppm;
            let fee_rate_ppm = if maker { 0 } else { fee_rate_ppm };
            let worst_fee = ceil(
                i128::from(size_micros)
                    .checked_mul(fee_rate_ppm.into())
                    .ok_or(Error::Invalid("paper fee cap"))?,
                4_000_000,
            )?;
            let risk = OrderRisk::new(intent, Micros::new(worst_fee), Micros::new(0))?;
            let sample = maker_sample.map(|s| CalibratedSample {
                recorded_size_micros: s.recorded_size_micros,
                recorded_fill_micros: s.recorded_fill_micros,
                delay_ms: s.delay_ms,
                fractional_delay_ms: s.fractional_delay_ms,
                refused: s.refused,
            });
            let sample = match (sample, cohort, maker) {
                (None, Some((cohort, profile)), true) => Some(cohort.sample(profile, id.get())?),
                (Some(_), Some(_), true) => {
                    return Err(Error::Invalid(
                        "paper replay has two maker calibration sources",
                    ))
                }
                (sample, _, _) => sample,
            };
            let simulator = CalibratedOrder::new(
                PaperAction {
                    outcome: Outcome::Up,
                    side,
                    price_pips,
                    size_micros,
                    role,
                    reason: "replay",
                },
                quote.into(),
                at_ms,
                end_ms,
                sample,
            )
            .map_err(|_| Error::Invalid("paper calibration order"))?;
            let simulator = if immediate_taker {
                simulator
                    .immediate_taker(at_ms)
                    .map_err(|_| Error::Invalid("paper immediate taker"))?
            } else if let Some(delay) = taker_delay_ms {
                simulator
                    .with_taker_delay(at_ms, delay)
                    .map_err(|_| Error::Invalid("paper taker delay"))?
            } else {
                simulator
            };
            let due = simulator.due_ms();
            let mut order = Record::new(
                risk,
                Pending {
                    simulator,
                    submitted_ms: at_ms,
                    fee_rate_ppm,
                    nominal_fee_rate_ppm,
                    full_taker,
                },
            )?;
            let room = match order.hold()? {
                Hold::Cash(cash) => cash.micros() <= account.free_cash()?,
                Hold::Shares(shares) => {
                    let (_, room) = account.available(instrument)?;
                    shares.is_none_or(|shares| shares.micros() <= room)
                }
            };
            if !room {
                let mut rejected = order.clone();
                rejected.observe_state(OrderState::Rejected, 0, true)?;
                account.insert(order)?;
                *account
                    .order_mut(&id.get())
                    .ok_or(Error::Invalid("paper rejected order owner"))? = rejected;
                return Ok(json!({"status":"insufficient_funds"}));
            }
            let prepared = order.clone();
            order.transition(OrderEvent::PlaceAccepted)?;
            order.observe_state(OrderState::Live, 0, true)?;
            account.insert(prepared)?;
            *account
                .order_mut(&id.get())
                .ok_or(Error::Invalid("paper order owner"))? = order;
            Ok(json!({"status":"pending","due_ms":due}))
        }
        Input::Poll {
            quote,
            executable_top,
            executable_depth_at_ms,
            delivery_rejected,
        } => {
            let order = account
                .orders()
                .get(&id.get())
                .ok_or(Error::Invalid("paper order owner"))?;
            require(
                executable_depth_at_ms.is_none_or(|received_ms| {
                    executable_top.is_some()
                        && order.simulator.uses_depth()
                        && fresh_taker_depth(received_ms, order.submitted_ms, at_ms)
                }),
                "paper arrival depth evidence",
            )?;
            if order.terminal() {
                return Ok(json!({"status":"already_terminal"}));
            }
            let mut simulator = order.simulator.clone();
            let top = executable_top
                .map(|(p, q)| -> Result<_> {
                    require((1..10_000).contains(&p), "paper depth price")?;
                    Ok((Price::new(p), Qty::new(q)?))
                })
                .transpose()?;
            let intent = order.core().risk().intent();
            let rate = order.fee_rate_ppm;
            let instrument = intent.instrument();
            let result = simulator.poll(at_ms, quote.into(), top, order.full_taker);
            let Some(result) = result else {
                account
                    .order_mut(&id.get())
                    .ok_or(Error::Invalid("paper order owner"))?
                    .simulator = simulator;
                return Ok(json!({"status":"pending"}));
            };
            let row = match result {
                CalibratedResult::Closed(reason) => json!({"status":format!("{reason:?}")}),
                CalibratedResult::Fill(_) if delivery_rejected => {
                    json!({"status":"risk_not_admitted"})
                }
                CalibratedResult::Fill(fill) => {
                    let price = i128::from(fill.price.pips());
                    let size = fill.size;
                    let raw_fee = i128::from(size.micros())
                        .checked_mul(rate.into())
                        .and_then(|n| n.checked_mul(price))
                        .and_then(|n| n.checked_mul(10_000i128.saturating_sub(price)))
                        .ok_or(Error::Invalid("paper calibration fee"))?;
                    let charge = ceil(raw_fee, 100_000_000_000_000)?;
                    let cash = collateral(fill.price, size.micros(), intent.side() == Side::Buy)
                        .map_err(|_| Error::Invalid("paper calibration notional"))?;
                    account.observe(ExecutionFact {
                        instrument,
                        key: fill_key(id)?,
                        execution: Execution::new(
                            intent.side(),
                            Micros::new(cash),
                            size,
                            Micros::new(charge),
                            Micros::new(0),
                        )?,
                        state: Settlement::Final,
                        evidence: Evidence::Direct,
                    })?;
                    json!({"status": if size == intent.signed_shares() {"filled"} else {"partial"},
                        "price_pips":fill.price.pips(),"filled_micros":size.micros(),"fee_micros":charge})
                }
            };
            let order = account
                .order_mut(&id.get())
                .ok_or(Error::Invalid("paper order owner"))?;
            if order.state() != OrderState::Matched {
                order.cancel_confirmed()?;
            }
            order.simulator = simulator;
            Ok(row)
        }
    }
}

fn fill_key(id: IntentId) -> Result<ExecutionKey> {
    Ok(ExecutionKey::new(id, b"calibrated-paper-fill")?)
}

pub(super) fn run(path: &Path, args: &[&str]) -> Result<String> {
    let cohort = match args {
        [] => None,
        [cohort, profile] => Some((MakerCohort::load(Path::new(cohort))?, *profile)),
        _ => {
            return Err(Error::Invalid(
                "paper-calibrated-replay TAPE.json [ORDERS.jsonl PROFILE]",
            ))
        }
    };
    let tape = serde_json::from_slice(&crate::engine::read_input(path)?)?;
    Ok(serde_json::to_string(&evaluate(
        tape,
        cohort.as_ref().map(|(cohort, profile)| (cohort, *profile)),
    )?)?)
}

fn evaluate(tape: Tape, cohort: Option<(&MakerCohort, &str)>) -> Result<Value> {
    require(
        (1..=8).contains(&tape.tokens.len()) && (1..=4096).contains(&tape.events.len()),
        "paper replay bounds",
    )?;
    let opening: Vec<_> = tape
        .tokens
        .iter()
        .map(|token| Ok((InstrumentId::from_decimal_str(token)?, Micros::new(0))))
        .collect::<Result<_>>()?;
    let mut account =
        ExecutionAccount::new(Micros::new(tape.cash_micros), &opening, 8, 4096, Some(1024))?;
    let mut rows = Vec::new();
    let mut last = 0;
    for point in tape.events {
        require(
            point.at_ms >= last && point.at_ms > 0,
            "paper replay time moved backward",
        )?;
        last = point.at_ms;
        let id = point.id;
        let result = candidate(&mut account, point, cohort)?;
        rows.push(
            json!({"at_ms":last,"id":id,"result":result,"free_cash_micros":account.free_cash()?}),
        );
    }
    let balances: Vec<_> = tape
        .tokens
        .iter()
        .zip(opening)
        .map(|(token, (instrument, _))| {
            let (_, available) = account.available(instrument)?;
            Ok(json!({"token":token,"available_shares_micros":available}))
        })
        .collect::<Result<_>>()?;
    Ok(
        json!({"rows":rows,"balances":balances,"settled_cash_micros":account.book().settled_cash().micros()}),
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn calibrated_replay_reserves_both_assets_releases_remaining_quantity_and_charges_sell_fee() {
        let quote = json!({"bid_pips":4500,"ask_pips":4700,"depth_at_ms":10000});
        let order = |token, size, side, role, sample| {
            json!({"kind":"order","token":token,"side":side,"role":role,
            "price_pips":4500,"size_micros":size,"end_ms":20000,"quote":quote,"maker_sample":sample,
            "fee_rate_ppm":50000,"full_taker":false})
        };
        let sample = json!({"recorded_size_micros":15000000,"recorded_fill_micros":3000000,"delay_ms":750,"refused":false});
        let poll = |level: Value| json!({"kind":"poll","quote":quote,"executable_top":level});
        let tape = json!({"cash_micros":10000000,"tokens":["12345","67890"],"events":[
            {"id":1,"at_ms":10000,"input":order("12345",5000000,"BUY","maker",sample.clone())},
            {"id":2,"at_ms":10001,"input":order("67890",20000000,"BUY","maker",sample)},
            {"id":1,"at_ms":10750,"input":poll(Value::Null)},
            {"id":1,"at_ms":10751,"input":poll(Value::Null)},
            {"id":3,"at_ms":10800,"input":order("12345",1000000,"SELL","taker",Value::Null)},
            {"id":3,"at_ms":11050,"input":poll(json!([5000,500000]))},
        ]});
        let result = evaluate(serde_json::from_value(tape).unwrap(), None).unwrap();
        assert_eq!(
            result.pointer("/rows/0/free_cash_micros"),
            Some(&json!(7_750_000))
        );
        assert_eq!(
            result.pointer("/rows/1/result/status"),
            Some(&json!("insufficient_funds"))
        );
        assert_eq!(
            result.pointer("/rows/2/free_cash_micros"),
            Some(&json!(9_550_000))
        );
        assert_eq!(
            result.pointer("/rows/3/result/status"),
            Some(&json!("already_terminal"))
        );
        assert_eq!(
            result.pointer("/rows/5/result/fee_micros"),
            Some(&json!(6_250))
        );
        assert_eq!(
            result.pointer("/balances/0/available_shares_micros"),
            Some(&json!(500_000))
        );
        assert_eq!(
            result.pointer("/settled_cash_micros"),
            Some(&json!(9_793_750))
        );
    }
}
