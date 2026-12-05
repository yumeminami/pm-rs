//! Audit primary control behavior from durable journal facts. Missing market
//! opportunities and drawdown pauses are permitted by the control cards.
use crate::wire::{
    evidence::{DecisionEvidence, Intent},
    record::RecordKind,
};

pub(super) fn mismatch(id: &str, kind: &RecordKind) -> Option<&'static str> {
    match (id, kind) {
        (
            "S002",
            RecordKind::Fill {
                lock,
                maker,
                levels,
                up,
                down,
                ..
            },
        ) if !lock || *maker || !complete_set(levels, up.0, down.0) => {
            Some("expected_atomic_complete_set")
        }
        ("S019", RecordKind::Fill { maker, lock, .. }) if !maker || *lock => {
            Some("expected_maker_fill")
        }
        ("S018" | "S034", RecordKind::Fill { lock, maker, .. }) if *lock || *maker => {
            Some("expected_single_token_ioc")
        }
        ("S034", RecordKind::Fill { levels, .. }) if levels.iter().any(|f| f.price_pips > 300) => {
            Some("paid_above_300_pips")
        }
        ("S035", RecordKind::Fill { .. }) => Some("expected_rejection_got_fill"),
        ("S035", RecordKind::GateReject(reject))
            if !(9000..=9900).contains(&reject.price_pips)
                || reject.edge_ppm.is_none_or(|e| e >= 0) =>
        {
            Some("expected_equal_price_rejection")
        }
        (
            _,
            RecordKind::Decision {
                intent, evidence, ..
            },
        ) if evidence.counted => decision_mismatch(id, intent, evidence),
        _ => None,
    }
}

fn decision_mismatch(
    id: &str,
    intent: &Intent,
    evidence: &DecisionEvidence,
) -> Option<&'static str> {
    match (id, intent) {
        ("S002", Intent::Lock { up, down })
            if (15..=270).contains(&evidence.t_rel_s)
                && up.0 == evidence.books[0].token.0
                && down.0 == evidence.books[1].token.0
                && qualifying_lock(evidence) =>
        {
            None
        }
        ("S002", _) => Some("expected_qualifying_complete_set"),
        ("S019", Intent::Quote { token, price_pips })
            if (10..270).contains(&evidence.t_rel_s)
                && (1000..=9000).contains(price_pips)
                && favourite_quote(evidence, token.0, *price_pips) =>
        {
            None
        }
        ("S019", _) => Some("expected_favourite_quote"),
        (
            "S034",
            Intent::Take {
                p_model_ppm: None, ..
            },
        ) if evidence.t_rel_s >= 300
            && evidence.order.order_limit_pips.is_none_or(|p| p <= 300) =>
        {
            None
        }
        ("S034", _) => Some("expected_post_window_low_price_entry"),
        (
            "S035",
            Intent::Take {
                p_model_ppm: Some(model),
                ..
            },
        ) if evidence.t_rel_s >= 270
            && (900_000..=990_000).contains(model)
            && evidence.order.order_limit_pips.is_none() =>
        {
            None
        }
        ("S035", _) => Some("expected_equal_price_rejection"),
        ("S018", Intent::Take { .. }) => None,
        ("S018", _) => Some("expected_tagged_follow_ioc"),
        _ => None,
    }
}

fn complete_set(levels: &[crate::wire::record::Fill], up: u32, down: u32) -> bool {
    let mut up_shares = 0_i64;
    let mut down_shares = 0_i64;
    for level in levels {
        if level.token.0 == up {
            up_shares = up_shares.saturating_add(level.shares_micros);
        } else if level.token.0 == down {
            down_shares = down_shares.saturating_add(level.shares_micros);
        } else {
            return false;
        }
    }
    up_shares > 0 && up_shares == down_shares
}

fn qualifying_lock(evidence: &DecisionEvidence) -> bool {
    let [up, down] = &evidence.books;
    up.best_ask_pips
        .zip(down.best_ask_pips)
        .zip(evidence.fee_schedule.as_ref())
        .and_then(|((up, down), fee)| pm_strategy::fill::lock_edge(up, down, fee.rate_ppm))
        .is_some_and(|edge| edge >= pm_strategy::fee::GATE_PPM)
}

fn favourite_quote(evidence: &DecisionEvidence, token: u32, price: u32) -> bool {
    let Some(book) = favourite(evidence) else {
        return false;
    };
    book.token.0 == token
        && book
            .best_bid_pips
            .zip(book.best_ask_pips)
            .is_some_and(|(bid, ask)| {
                (bid..ask).contains(&price)
                    && price.saturating_sub(bid) <= ask.saturating_sub(bid) / 2
            })
}

fn favourite(evidence: &DecisionEvidence) -> Option<&crate::wire::evidence::BookEvidence> {
    let [up, down] = &evidence.books;
    let midpoint = |book: &crate::wire::evidence::BookEvidence| {
        book.best_bid_pips?.checked_add(book.best_ask_pips?)
    };
    match midpoint(up)?.cmp(&midpoint(down)?) {
        std::cmp::Ordering::Greater => Some(up),
        std::cmp::Ordering::Less => Some(down),
        std::cmp::Ordering::Equal => None,
    }
}
