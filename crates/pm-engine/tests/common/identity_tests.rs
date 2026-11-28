//! Configured identities survive restarts, absent keys and independent peers.
//! All key material in this module is public synthetic test data.
use super::*;

const KEY: [u8; 32] = [2; 32];
pub(super) fn identity(signature_type: u8, exchange: &str) -> Value {
    let signer = format!(
        "0x{}",
        hex::encode(pm_sign::EoaSigner::new(&KEY).unwrap().address().unwrap())
    );
    json!({"protocol_version":2,"chain_id":137,"exchange":exchange,
        "signature_type":signature_type,"signer":signer,
        "maker":if signature_type==3 {format!("0x{}", "ab".repeat(20))} else {signer},
        "builder":format!("0x{}","bc".repeat(32)),"metadata":format!("0x{}","cd".repeat(32))})
}
fn config(s: &Scenario, value: &Value) -> PathBuf {
    let path = s.dir.join("identity.json");
    fs::write(&path, value.to_string()).unwrap();
    path
}
pub(super) fn write_key(s: &Scenario, bytes: &[u8]) {
    let path = s
        .credential_directory
        .as_ref()
        .unwrap()
        .join("pm-signing-key");
    fs::write(&path, bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
}
fn setup(signature_type: u8, exchange: &str, fill: bool) -> (Scenario, Value) {
    let mut flags = vec!["--exchange", exchange];
    if fill {
        flags.push("--fill-during-cancel");
    }
    let mut s = Scenario::with_version(&flags, 10_000_000, 3);
    let directory = s.dir.join("credential-directory");
    fs::create_dir(&directory).unwrap();
    s.credential_directory = Some(directory);
    // systemd-style trailing newline and optional prefix are both accepted.
    write_key(&s, format!("0x{}\r\n", hex::encode(KEY)).as_bytes());
    let expected = identity(signature_type, exchange);
    let path = config(&s, &expected);
    let state = s.run(
        "init-account",
        &["10000000", "1234", path.to_str().unwrap()],
    );
    assert_eq!(state["account"], expected);
    assert_eq!(state["accounting_version"], 3);
    (s, expected)
}
pub(super) fn remove_key(s: &Scenario) {
    fs::remove_file(
        s.credential_directory
            .as_ref()
            .unwrap()
            .join("pm-signing-key"),
    )
    .unwrap();
}
pub(super) fn segment(s: &Scenario) -> Vec<u8> {
    fs::read(s.journal.join("seg-00000000000000000001.pmj")).unwrap()
}
fn prepared(s: &Scenario) -> Value {
    let bytes = segment(s);
    let mut tail = bytes.as_slice();
    while !tail.is_empty() {
        let frame = pm_codec::decode_at(tail, 0).unwrap();
        if frame.header.kind == 3 {
            return serde_json::from_slice(
                pm_journal::decode_prepared(frame.payload)
                    .unwrap()
                    .signed_order(),
            )
            .unwrap();
        }
        tail = &tail[frame.total_len()..];
    }
    panic!("missing Prepared");
}
fn secrets_absent(s: &Scenario, bytes: &[u8]) {
    for canary in [
        hex::encode(KEY),
        hex::encode(hex::encode(KEY)),
        s.credential_directory
            .as_ref()
            .unwrap()
            .to_string_lossy()
            .to_string(),
    ] {
        assert!(!bytes.windows(canary.len()).any(|b| b == canary.as_bytes()));
    }
}

#[test]
fn configured_eoa_and_wallet_recover_and_cancel_without_keys_or_mutable_config() {
    for kind in [0, 3] {
        for exchange in [pm_venue::CTF_EXCHANGE, pm_venue::NEG_RISK_EXCHANGE] {
            let (s, expected) = setup(kind, exchange, false);
            let accepted = s.place(1, "BUY");
            held(&accepted, "Ack", 10_000_000, 0, 2_200_000);
            let body = prepared(&s);
            for field in ["maker", "builder", "metadata"] {
                assert_eq!(body["order"][field], expected[field]);
            }
            assert_eq!(body["order"]["signer"], expected["maker"]);
            assert_eq!(body["order"]["signatureType"], kind);
            let length = hex::decode(
                body["order"]["signature"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("0x"),
            )
            .unwrap()
            .len();
            assert_eq!(
                length,
                if kind == 3 {
                    pm_sign::POLY_1271_SIGNATURE_LEN
                } else {
                    65
                }
            );
            remove_key(&s);
            // Later config edits must not substitute identities while replaying.
            fs::write(s.dir.join("identity.json"), "unusable-config").unwrap();
            assert_eq!(s.run("info", &[]), accepted);
            let recovered = s.run("recover", &[]);
            assert_eq!(recovered["account"], expected);
            assert_eq!(recovered["orders"][0]["state"], "Ack");
            assert_eq!(recovered["alarm"], false);
            let canceled = s.run("cancel", &["1"]);
            held(&canceled, "Canceled", 10_000_000, 0, 0);
            assert_eq!(canceled["account"], expected);
            assert_eq!(s.run("info", &[]), canceled);
            assert_eq!(s.posts(), 1);
            secrets_absent(&s, &segment(&s));
            secrets_absent(&s, canceled.to_string().as_bytes());
        }
    }
}

#[test]
fn invalid_credentials_never_prepare_or_send_an_order() {
    let (s, _) = setup(3, pm_venue::CTF_EXCHANGE, false);
    let before = segment(&s);
    for bad in [
        hex::encode([3; 32]),
        hex::encode([0; 32]),
        "invalid-key-canary".into(),
        "01".repeat(400),
        "02".repeat(31),
    ] {
        write_key(&s, bad.as_bytes());
        let output = s
            .command("place", &[s.input(1, "BUY").to_str().unwrap()])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(!String::from_utf8_lossy(&output.stderr).contains(&bad));
        assert_eq!(segment(&s), before);
    }
    remove_key(&s);
    s.rejects("place", &[s.input(1, "BUY").to_str().unwrap()]);
    let path = s
        .credential_directory
        .as_ref()
        .unwrap()
        .join("pm-signing-key");
    fs::create_dir(&path).unwrap();
    s.rejects("place", &[s.input(1, "BUY").to_str().unwrap()]);
    fs::remove_dir(&path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{symlink, PermissionsExt};
        write_key(&s, hex::encode(KEY).as_bytes());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        s.rejects("place", &[s.input(1, "BUY").to_str().unwrap()]);
        remove_key(&s);
        symlink(s.dir.join("identity.json"), &path).unwrap();
        s.rejects("place", &[s.input(1, "BUY").to_str().unwrap()]);
        remove_key(&s);
        assert!(Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success());
        // A read-only open of this FIFO would hang; reject it before opening.
        let mut child = Process(
            s.command("place", &[s.input(1, "BUY").to_str().unwrap()])
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                assert!(!status.success());
                break;
            }
            assert!(Instant::now() < deadline, "credential FIFO blocked open");
            thread::sleep(Duration::from_millis(10));
        }
        remove_key(&s);
    }
    assert_eq!(segment(&s), before);
    assert_eq!(s.posts(), 0);
    assert!(s.run("info", &[])["orders"].as_array().unwrap().is_empty());
    write_key(&s, hex::encode(KEY).as_bytes());
    held(&s.place(1, "BUY"), "Ack", 10_000_000, 0, 2_200_000);
}

#[test]
fn account_validation_precedes_initialization_and_identity_cannot_be_replaced() {
    let s = Scenario::with_version(&[], 10_000_000, 3);
    for change in [
        json!({"protocol_version":3}),
        json!({"chain_id":1}),
        json!({"exchange":format!("0x{}","aa".repeat(20))}),
        json!({"signature_type":1}),
        json!({"signature_type":2}),
        json!({"signature_type":4}),
        json!({"maker":format!("0x{}","00".repeat(20))}),
        json!({"signer":"0x22"}),
        json!({"signature_type":0}),
        json!({"builder":"0x00"}),
        json!({"private_key":"configuration-must-not-contain-keys"}),
    ] {
        let mut value = identity(3, pm_venue::CTF_EXCHANGE);
        value
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let path = config(&s, &value);
        s.rejects(
            "init-account",
            &["10000000", "1234", path.to_str().unwrap()],
        );
        assert!(!s.journal.exists());
    }
    let s = Scenario::new(&[], 10_000_000);
    let before = segment(&s);
    let path = config(&s, &identity(3, pm_venue::CTF_EXCHANGE));
    s.rejects(
        "init-account",
        &["10000000", "1234", path.to_str().unwrap()],
    );
    assert_eq!(segment(&s), before);
    assert_eq!(s.run("info", &[])["accounting_version"], 2);
}

#[test]
fn prepared_wallet_orders_survive_kill_without_resigning_or_reposting() {
    for point in [
        "after-prepared-commit",
        "after-http",
        "after-response-commit",
    ] {
        let (s, expected) = setup(3, pm_venue::CTF_EXCHANGE, false);
        s.kill_at("place", &[s.input(1, "BUY").to_str().unwrap()], point);
        let body = prepared(&s);
        remove_key(&s);
        fs::remove_file(s.dir.join("identity.json")).unwrap();
        let state = s.run("recover", &[]);
        assert_eq!(state["account"], expected);
        held(
            &state,
            match point {
                "after-prepared-commit" => "UnknownHeld",
                "after-http" => "Live",
                _ => "Ack",
            },
            10_000_000,
            0,
            2_200_000,
        );
        assert_eq!(s.posts(), usize::from(point != "after-prepared-commit"));
        assert_eq!(prepared(&s), body);
        assert_eq!(s.run("info", &[]), state);
    }
}

pub(super) fn configured_reading(hash: &str, expected: &Value) -> Value {
    let mut reading = receipt_rpc::reading(hash, expected["maker"].as_str().unwrap());
    let mut receipt: Value = serde_json::from_str(reading["receipt"].as_str().unwrap()).unwrap();
    for log in receipt["result"]["logs"].as_array_mut().unwrap() {
        log["address"] = expected["exchange"].clone();
        let mut data = hex::decode(log["data"].as_str().unwrap().trim_start_matches("0x")).unwrap();
        for (index, name) in [(5, "builder"), (6, "metadata")] {
            data[index * 32..(index + 1) * 32].copy_from_slice(
                &hex::decode(expected[name].as_str().unwrap().trim_start_matches("0x")).unwrap(),
            );
        }
        log["data"] = json!(format!("0x{}", hex::encode(data)));
    }
    reading["receipt"] = json!(receipt.to_string());
    reading
}

#[test]
fn discovery_authenticates_eoa_but_books_wallet_receipts_from_committed_identity() {
    let (s, expected) = setup(3, pm_venue::NEG_RISK_EXCHANGE, true);
    let input = s.input(1, "BUY");
    edit(&input, json!({"cash_fee_cap":100_000}));
    s.run("place", &[input.to_str().unwrap()]);
    s.run("cancel", &["1"]);
    remove_key(&s);
    fs::remove_file(s.dir.join("identity.json")).unwrap();
    let pending = s.run("info", &[]);
    let hash = pending["orders"][0]["hash"].as_str().unwrap();
    let server = clob::Clob::new(vec![clob::page(
        vec![clob::row(
            hash,
            expected["maker"].as_str().unwrap(),
            "wallet-trade",
            "5",
        )],
        "LTE=",
    )]);
    let reading = configured_reading(hash, &expected);
    let a = receipt_rpc::Rpc::new(reading.clone());
    let b = receipt_rpc::Rpc::new(reading);
    // Using the wallet as the L2 address is wrong, even though it owns the order.
    let (config, providers) =
        discovery_tests::configs(&s, expected["maker"].as_str().unwrap(), &server, &a, &b);
    s.rejects(
        "sync-trades",
        &["1", config.to_str().unwrap(), providers.to_str().unwrap()],
    );
    assert!(server.calls().is_empty());
    assert_eq!(s.run("info", &[]), pending);
    let (config, providers) =
        discovery_tests::configs(&s, expected["signer"].as_str().unwrap(), &server, &a, &b);
    let booked = s.run(
        "sync-trades",
        &["1", config.to_str().unwrap(), providers.to_str().unwrap()],
    );
    held(&booked, "Matched", 7_970_000, 5_000_000, 0);
    assert_eq!(booked["account"], expected);
    assert_eq!(booked["financial_pending"], false);
    assert_eq!(booked["alarm"], false);
    let request = server.calls()[0].to_lowercase();
    assert!(request.contains(&format!(
        "poly_address: {}",
        expected["signer"].as_str().unwrap()
    )));
    assert_eq!(a.calls().len(), 4);
    assert_eq!(b.calls().len(), 4);
    drop(server);
    drop(a);
    drop(b);
    fs::remove_file(s.dir.join("credentials.json")).unwrap();
    assert_eq!(s.run("info", &[]), booked);
    assert_eq!(s.posts(), 1);
    secrets_absent(&s, &segment(&s));
}
