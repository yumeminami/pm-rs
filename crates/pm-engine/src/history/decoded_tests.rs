//! Reference serde/hash oracles for value reuse, owned results and bounded eviction.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::*;

fn encoded(id: u64, padding: usize) -> Arc<Vec<u8>> {
    Arc::new(serde_json::to_vec(&serde_json::json!({
        "input":{"id":id,"token":"1234","side":"BUY","price":"0.40","size":"1",
            "order_type":"GTD","expiration":1300,"salt":1,"timestamp_ms":1000000},
        "hash":([0u8;32]),"unsigned":true,"identity":crate::identity::Identity::legacy().unwrap(),
        "owner":"test","prepared":null,"cancel":null,"version":6,"receipt_source":null,
        "state":"canceled","revision":0,"ceiling":null,"cash_fee":0,"share_fee":0,
        "totals":crate::model::ExecutionStats::default(),"matched":0,"reconcile":false,
        "started":true,"cursor":null,"error":"x".repeat(padding),"trades":{},"receipts":[],
        "quantity":0,"strategy":{"id":id}
    })).unwrap())
}
fn compare(cache: &mut Decoded, bytes: Arc<Vec<u8>>) -> Entry {
    let reference: Entry = serde_json::from_slice(&bytes).unwrap();
    let (entry, hash) = cache.get(bytes.clone()).unwrap();
    assert_eq!(entry, reference);
    assert_eq!(hash, pm_codec::sha256(&bytes));
    entry
}

#[test]
fn exact_bytes_reuse_owned_entries_and_same_id_changes_cannot_hit() {
    let mut cache = Decoded::default();
    let bytes = encoded(7, 0);
    let mut returned = compare(&mut cache, bytes.clone());
    returned.input.price = "0.99".into();
    returned.strategy = None;
    assert_eq!(
        compare(&mut cache, Arc::new(bytes.as_ref().clone()))
            .input
            .price,
        "0.40"
    );
    assert_eq!(cache.values.len(), 1);
    let mut changed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    changed["cash_fee"] = serde_json::json!(13);
    let changed = Arc::new(serde_json::to_vec(&changed).unwrap());
    compare(&mut cache, changed);
    assert_eq!(cache.values.len(), 2);
    compare(&mut cache, bytes);
    assert_eq!(cache.values.len(), 2);
}

#[test]
fn eviction_oversize_and_parse_failure_keep_reference_results_and_bounds() {
    let mut cache = Decoded::default();
    for id in 1..=10 {
        compare(&mut cache, encoded(id, 0));
        assert!(cache.values.len() <= VALUES && cache.bytes <= LIMIT);
    }
    assert_eq!(cache.values.len(), VALUES);
    assert_eq!(cache.values.front().unwrap().entry.input.id, 3);
    for id in 11..=14 {
        compare(&mut cache, encoded(id, LIMIT / 2 - 2000));
        assert!(cache.values.len() <= VALUES && cache.bytes <= LIMIT);
    }
    let before = (cache.values.len(), cache.bytes);
    compare(&mut cache, encoded(15, LIMIT));
    assert_eq!((cache.values.len(), cache.bytes), before);
    assert!(cache.get(Arc::new(b"{".to_vec())).is_err());
    assert_eq!((cache.values.len(), cache.bytes), before);
    compare(&mut cache, encoded(1, 0));
}

#[test]
fn remembered_publication_still_requires_complete_returned_bytes() {
    let mut cache = Decoded::default();
    let bytes = encoded(1, 0);
    let entry = serde_json::from_slice(&bytes).unwrap();
    cache.remember(bytes.clone(), entry, pm_codec::sha256(&bytes));
    compare(&mut cache, bytes);
    assert_eq!(cache.values.len(), 1);
    compare(&mut cache, encoded(1, 1));
    assert_eq!(cache.values.len(), 2);
}
