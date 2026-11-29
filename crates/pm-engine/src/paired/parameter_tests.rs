//! Numeric account examples and hostile/retried configuration boundaries.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::{
    config::Symbol,
    owner::hash,
    parameters::Document,
    sources::Bindings,
    state::*,
    tests::{apply, config, seeded},
};
use serde_json::json;

fn change(s: &State, document: Document) -> Input {
    Input::Parameters {
        expected: hash(&s.effective_parameters()).unwrap(),
        document,
    }
}
fn rejected(s: &State, input: Input) {
    let before = s.digest().unwrap();
    assert!(s
        .plan(Event {
            sequence: s.sequence + 1,
            at_ms: s.now.max(1000),
            input
        })
        .is_err());
    assert_eq!(s.digest().unwrap(), before);
}
fn document(s: &State) -> Document {
    let mut d = s.effective_parameters().document;
    d.reference = "synthetic-new-parameters".into();
    d
}
#[test]
fn paired_rejects_authenticated_budget_contract() {
    let mut s = seeded(config(), 100_000_000_000, 4000, 6000);
    let mut d = document(&s);
    d.v3_budget_taker = Some(crate::strategy_runtime::budget::Profile {
        version: 1,
        share_limits: crate::strategy_runtime::budget::ShareLimits::NominalTargets,
        btc_cash_cap_micros: 1_000_000,
        eth_cash_cap_micros: 0,
        fee_rate_bound_ppt: 1_000_000_000_000,
    });
    assert!(matches!(
        s.configure(hash(&s.effective_parameters()).unwrap(), &d),
        Err(crate::Error::Invalid(
            "budget profile requires authenticated V3 owner"
        ))
    ));
}
#[test]
fn complete_documents_reject_ambiguous_profiles_fields_units_and_bounds() {
    let d = Document::opening(&config());
    let raw = serde_json::to_vec(&d).unwrap();
    assert_eq!(Document::parse(&raw).unwrap(), d);
    let value = serde_json::to_value(&d).unwrap();
    let mut bad = vec![];
    let mut v = value.clone();
    v["profiles"] = json!([]);
    bad.push(v);
    let mut v = value.clone();
    v["profiles"][1]["symbol"] = json!("btc");
    bad.push(v);
    let mut v = value.clone();
    v["profiles"].as_array_mut().unwrap().reverse();
    bad.push(v);
    let mut v = value.clone();
    v["profiles"][0]["total_net_micros"] = json!(1);
    bad.push(v);
    let mut v = value.clone();
    v["secret"] = json!("must-not-enter-journal");
    bad.push(v);
    let mut v = value.clone();
    v["version"] = json!(2);
    bad.push(v);
    let mut v = value.clone();
    v["reference"] = json!("x".repeat(129));
    bad.push(v);
    for field in [
        "shrink_ppt",
        "delta_ppt",
        "maker_edge_ppt",
        "taker_edge_ppt",
        "fee_rate_ppt",
    ] {
        for number in [json!(-1), json!(1_000_000_000_001i64), json!(0.5)] {
            let mut v = value.clone();
            v["profiles"][0][field] = number;
            bad.push(v);
        }
    }
    for field in ["base_qty_micros", "market_net_micros", "market_cost_micros"] {
        let mut v = value.clone();
        v["profiles"][1][field] = json!(0);
        bad.push(v);
        let mut v = value.clone();
        v["profiles"][1].as_object_mut().unwrap().remove(field);
        bad.push(v);
    }
    for field in ["total_cost_micros", "total_net_micros"] {
        let mut v = value.clone();
        v[field] = json!(0);
        bad.push(v);
    }
    for v in bad {
        assert!(
            Document::parse(&serde_json::to_vec(&v).unwrap()).is_err(),
            "{v}"
        );
    }
    let raw = String::from_utf8(raw).unwrap();
    assert!(Document::parse(
        raw.replacen("\"version\":1", "\"version\":1,\"version\":1", 1)
            .as_bytes()
    )
    .is_err());
    assert!(Document::parse(
        raw.replacen(
            "\"symbol\":\"btc\"",
            "\"symbol\":\"btc\",\"symbol\":\"btc\"",
            1
        )
        .as_bytes()
    )
    .is_err());
    let padded = format!("{raw}{}", " ".repeat(pm_ctl::PAIRED_DOCUMENT_LIMIT));
    assert!(Document::parse(padded.as_bytes()).is_err());
}
#[test]
fn two_asset_fees_and_holds_are_distinct_and_old_fees_survive_update_and_finality() {
    let mut c = config();
    c.cash_micros = 20_000_000;
    c.params.shrink_ppt = 0;
    let mut eth = c.markets[0].clone();
    eth.id = 2;
    eth.symbol = Symbol::Eth;
    eth.up = "3".into();
    eth.down = "4".into();
    c.markets.push(eth);
    let mut s = seeded(c, 90_000_000_000, 4000, 4500);
    for twap in [false, true] {
        let r = &s.references[&Symbol::Btc];
        let points = if twap { r.twap.clone() } else { r.spot.clone() };
        apply(
            &mut s,
            1_000_000,
            Input::Reference {
                symbol: Symbol::Eth,
                twap,
                points,
            },
        );
    }
    let mut d = document(&s);
    d.profiles[0].fee_rate_ppt = 50_000_000_000;
    d.profiles[1].fee_rate_ppt = 10_000_000_000;
    d.profiles[1].base_qty_micros = 5_000_000;
    let input = change(&s, d);
    apply(&mut s, 1_000_000, input);
    // At 0.40, per-share fees are 0.05*.4*.6=.012 and .01*.4*.6=.0024.
    for (market, unit) in [(1, 412_000_000_000), (2, 402_400_000_000)] {
        let spec = Spec {
            id: 1,
            market,
            leg: super::config::Leg::Up,
            kind: Kind::Fok,
            price_pips: 4000,
            qty_micros: 10_000_000,
            ready_ms: s.now,
            expires_ms: 1_300_000,
        };
        assert_eq!(s.unit(&spec).unwrap(), unit);
        assert_eq!(cost(spec.qty_micros, unit).unwrap(), unit / 100_000);
    }
    apply(&mut s, 1_000_000, Input::Resume);
    // Waiting orders reserve their own asset's fee and share amount.
    let reservations = s.reservations().unwrap();
    for (market, qty, unit) in [
        (1, 10_000_000, 462_375_000_000),
        (2, 5_000_000, 452_475_000_000),
    ] {
        assert!(reservations
            .iter()
            .any(|r| r.market == market && r.remaining_micros == qty && r.unit_cost_ppt == unit));
    }
    // Each FOK needs depth received after its waiting deadline. The other asset's
    // older snapshot cannot fill a due order; refresh and schedule it again.
    for (market, at) in [(1, 1_000_250), (2, 1_000_251), (2, 1_000_501)] {
        apply(
            &mut s,
            at,
            Input::Book {
                market,
                leg: super::config::Leg::Up,
                source_ms: at,
                bids: vec![(4000, 20_000_000)],
                asks: vec![(4500, 20_000_000)],
            },
        );
    }
    assert_eq!(s.rows.len(), 2);
    assert_eq!(
        (s.rows[0].shares, s.rows[0].cash, s.rows[0].fee),
        (10_000_000, 4_500_000, 123_750)
    );
    assert_eq!(
        (s.rows[1].shares, s.rows[1].cash, s.rows[1].fee),
        (5_000_000, 2_250_000, 12_375)
    );
    apply(&mut s, 1_000_502, Input::Pause);
    assert_eq!(s.free_cash().unwrap(), 13_113_875);
    let mut d = document(&s);
    for p in &mut d.profiles {
        p.fee_rate_ppt = 0;
    }
    let input = change(&s, d);
    apply(&mut s, 1_000_503, input);
    let before_finality = s.clone();
    for reversed in [false, true] {
        let mut s = before_finality.clone();
        for execution in [1, 2] {
            apply(
                &mut s,
                1_000_504,
                Input::Finality {
                    execution,
                    reversed,
                },
            );
        }
        assert_eq!(
            s.free_cash().unwrap(),
            if reversed { 20_000_000 } else { 13_113_875 }
        );
        assert_eq!(
            s.execution.book().cash_fees().micros(),
            if reversed { 0 } else { 136_125 }
        );
        assert_eq!(s.rows[0].fee, 123_750);
        assert_eq!(s.rows[1].fee, 12_375);
    }
}
#[test]
fn quote_size_changes_only_after_pause_and_resume_and_lower_limits_keep_inventory() {
    let mut s = seeded(config(), 100_000_000_000, 4000, 6000);
    apply(&mut s, 1_000_000, Input::Resume);
    let mut d = document(&s);
    d.profiles[0].base_qty_micros = 3_000_000;
    rejected(&s, change(&s, d.clone()));
    let mut inconsistent = s.clone();
    inconsistent.paused = true;
    rejected(&inconsistent, change(&inconsistent, d.clone()));
    apply(&mut s, 1_000_250, Input::Clock);
    apply(
        &mut s,
        1_000_251,
        Input::Trade {
            market: 1,
            leg: super::config::Leg::Up,
            source_ms: 1_000_251,
            sell_aggressor: true,
            price_pips: 4000,
            qty_micros: 4_000_000,
        },
    );
    apply(&mut s, 1_000_252, Input::Pause);
    let rows = s.rows.clone();
    let input = change(&s, d.clone());
    apply(&mut s, 1_000_253, input);
    assert_eq!(s.free_cash().unwrap(), 8_400_000);
    assert_eq!(s.rows, rows);
    assert!(s.paused && s.execution.orders().values().all(|o| !o.active()));
    apply(&mut s, 1_000_254, Input::Resume);
    assert!(s
        .execution
        .orders()
        .values()
        .filter(|o| o.active())
        .all(|o| o.spec.qty_micros == 3_000_000));
    assert_eq!(
        s.execution.orders().values().filter(|o| o.active()).count(),
        2
    );
    apply(&mut s, 1_000_255, Input::Pause);
    d.total_cost_micros = 1_000_000;
    let input = change(&s, d);
    apply(&mut s, 1_000_256, input);
    assert_eq!(s.positions().unwrap()[0].cost_micros, 1_600_000);
    apply(&mut s, 1_000_257, Input::Resume);
    assert!(s.execution.orders().values().all(|o| !o.active()));
    assert_eq!(s.rows, rows);
    assert_eq!(s.free_cash().unwrap(), 8_400_000);
}
#[test]
fn effective_identity_is_stable_across_market_state_but_not_aba_and_binds_every_record() {
    let mut s = State::new(config()).unwrap();
    let opening = s.effective_parameters();
    let mut changed_registry = s.clone();
    changed_registry.config.markets.clear();
    changed_registry.config.cash_micros = 1;
    assert_eq!(
        hash(&opening).unwrap(),
        hash(&changed_registry.effective_parameters()).unwrap()
    );
    let first = s.clone();
    let d = document(&s);
    let input = change(&s, d.clone());
    let r1 = apply(&mut s, 1000, input.clone());
    rejected(&s, input); // stale compare value
    rejected(&s, change(&s, d)); // identical document
    let r2 = apply(&mut s, 1001, Input::Clock);
    let input = change(&s, opening.document.clone());
    let r3 = apply(&mut s, 1002, input);
    assert_ne!(
        hash(&s.effective_parameters()).unwrap(),
        hash(&opening).unwrap()
    );
    assert_eq!(s.effective_parameters().revision, 2);
    rejected(
        &s,
        Input::Parameters {
            expected: hash(&opening).unwrap(),
            document: document(&s),
        },
    );
    for resim in [false, true] {
        let mut replay = first.clone();
        for record in [&r1, &r2, &r3] {
            for wrong in [None, Some([0; 32])] {
                let mut altered = record.clone();
                altered.parameters_sha256 = wrong;
                assert!(replay.clone().replay(&altered, resim).is_err());
            }
            replay.replay(record, resim).unwrap();
        }
        assert_eq!(replay.digest().unwrap(), s.digest().unwrap());
    }
}
#[test]
fn control_uses_uid_session_and_id_without_consuming_failed_requests_or_resetting_sources() {
    let mut s = State::new(config()).unwrap();
    apply(
        &mut s,
        1000,
        Input::StreamStart {
            uid: 42,
            bindings: Bindings {
                version: 1,
                reference_provider: [8; 32],
                symbols: vec![pm_feeds::ReferenceSymbol::Btc],
                books: [super::config::Leg::Up, super::config::Leg::Down]
                    .into_iter()
                    .map(|leg| super::sources::PairedBinding {
                        market: 1,
                        leg,
                        book: pm_feeds::BookBinding {
                            version: 2,
                            provider: [7; 32],
                            condition: [3; 32],
                            instrument: config().markets[0].token(leg).unwrap().bytes(),
                        },
                    })
                    .collect(),
            },
        },
    );
    let d = document(&s);
    rejected(&s, change(&s, d.clone())); // normalized bypass after streaming
    let expected = hex::encode(hash(&s.effective_parameters()).unwrap());
    let doc = serde_json::to_string(&d).unwrap();
    let request = |uid, session, document: String| Input::Control {
        uid,
        request: pm_ctl::Request {
            version: 1,
            session,
            request_id: "same-request".into(),
            action: pm_ctl::Action::PairedConfigure {
                expected: expected.clone(),
                document,
            },
        },
    };
    rejected(&s, request(43, 1, doc.clone()));
    rejected(&s, request(42, 2, doc.clone()));
    rejected(
        &s,
        request(
            42,
            1,
            doc.replacen("\"version\":1", "\"version\":1,\"version\":1", 1),
        ),
    );
    assert!(s.sources.as_ref().unwrap().requests.is_empty());
    let prior = s.sources.as_ref().unwrap().view().unwrap();
    let original = s.clone();
    let r = apply(&mut s, 1001, request(42, 1, doc.clone()));
    let mut after = s.sources.as_ref().unwrap().view().unwrap();
    after["requests"] = json!([]);
    assert_eq!(after, prior);
    rejected(&s, request(42, 1, doc));
    for resim in [false, true] {
        let mut replay = original.clone();
        replay.replay(&r, resim).unwrap();
        assert_eq!(replay.digest().unwrap(), s.digest().unwrap());
    }
}
