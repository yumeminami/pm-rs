//! The venue's independent decision must bind policy to the committed order.
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
use super::*;
use pm_types::*;
fn fixture() -> (MarketOrder, PreparedReceipt, ExpectedSignedOrder) {
    let intent = Intent::new(
        IntentId::new(1).unwrap(),
        InstrumentId::from_decimal_str("1234").unwrap(),
        Side::Buy,
        Price::new(4310),
        Qty::from_decimal_str("5").unwrap(),
        OrderType::Gtd,
        UnixSeconds::new(1260),
    )
    .unwrap();
    let policy = MarketOrder {
        intent,
        metadata: MarketMeta {
            instrument: intent.instrument(),
            tick: Price::new(10),
            minimum: Qty::from_decimal_str("5").unwrap(),
            start_ns: 900_000_000_000,
            end_ns: 1_200_000_000_000,
            closed_at_ns: None,
            active: true,
            accepting: true,
            order_book: true,
            closed: false,
        },
    };
    let receipt=pm_journal::decode_prepared_receipt(format!("private=1\trequest_sha256={}\trequest_len=2\texpiration=1260\torder_type=Gtd\tintent_id=1\torder_hash={}\tsig_sha256={}","11".repeat(32),"22".repeat(32),"33".repeat(32)).as_bytes()).unwrap();
    let expected = ExpectedSignedOrder {
        post_only: false,
        buy_budget: None,
        order: pm_sign::Order {
            salt: [1; 32],
            maker: [2; 20],
            signer: [2; 20],
            token_id: intent.instrument().bytes(),
            maker_amount: pm_sign::word(&2_155_000u64.to_be_bytes()).unwrap(),
            taker_amount: pm_sign::word(&5_000_000u64.to_be_bytes()).unwrap(),
            side: 0,
            signature_type: 0,
            timestamp: [1; 32],
            metadata: [0; 32],
            builder: [0; 32],
        },
        domain: pm_sign::Domain {
            version: 2,
            chain_id: 137,
            exchange: [4; 20],
        },
        authorizer: [2; 20],
        wallet_signer: crate::WalletSigner::Owner,
    };
    (policy, receipt, expected)
}
#[test]
fn venue_rejects_expired_or_closed_orders_without_an_engine_policy_check() {
    let (mut policy, receipt, expected) = fixture();
    let bounds = pm_clock::Bounds {
        lower_ns: 1_073_000_000_000,
        upper_ns: 1_074_000_000_000,
    };
    assert!(policy.check(&receipt, &expected, bounds).is_ok());
    assert!(policy
        .check(
            &receipt,
            &expected,
            pm_clock::Bounds {
                lower_ns: bounds.lower_ns + 1,
                upper_ns: bounds.upper_ns + 1
            }
        )
        .is_err());
    policy.metadata.closed = true;
    assert!(policy.check(&receipt, &expected, bounds).is_err());
}
#[test]
fn another_signed_order_cannot_borrow_a_valid_market_policy() {
    for field in 0..4 {
        let (policy, receipt, mut expected) = fixture();
        match field {
            0 => expected.order.token_id = [4; 32],
            1 => expected.order.maker_amount = pm_sign::word(&2_156_000u64.to_be_bytes()).unwrap(),
            2 => expected.order.taker_amount = pm_sign::word(&5_010_000u64.to_be_bytes()).unwrap(),
            _ => expected.order.side = 1,
        }
        assert!(policy
            .check(
                &receipt,
                &expected,
                pm_clock::Bounds {
                    lower_ns: 1_000_000_000_000,
                    upper_ns: 1_001_000_000_000
                }
            )
            .is_err());
    }
    let (mut policy, receipt, expected) = fixture();
    policy.intent = Intent::new(
        IntentId::new(2).unwrap(),
        policy.intent.instrument(),
        Side::Buy,
        policy.intent.price(),
        policy.intent.signed_shares(),
        OrderType::Gtd,
        UnixSeconds::new(1260),
    )
    .unwrap();
    assert!(policy
        .check(
            &receipt,
            &expected,
            pm_clock::Bounds {
                lower_ns: 1_000_000_000_000,
                upper_ns: 1_001_000_000_000
            }
        )
        .is_err());
}
